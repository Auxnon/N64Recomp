// node --test rust/wasm/*.test.mjs

import assert from 'node:assert';
import http from 'node:http';
import test from 'node:test';

import { GONE, NOTHING, Ring } from './net-ring.mjs';
import { ICE, relay } from './relay.mjs';

const serve = async (t, options) => {
    const server = http.createServer();
    relay(server, options);
    await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
    t.after(() => server.close());
    const { port } = server.address();
    return (query, origin = `http://127.0.0.1:${port}`) => {
        const socket = new WebSocket(`ws://127.0.0.1:${port}/net?${query}`, { headers: { origin } });
        socket.binaryType = 'arraybuffer';
        const came = [];
        const waiting = [];
        const push = (what) => (waiting.length ? waiting.shift()(what) : came.push(what));
        socket.onmessage = ({ data }) => push(typeof data === 'string' ? JSON.parse(data)
            : [new DataView(data).getUint32(0), Buffer.from(data, 4).toString()]);
        socket.onclose = () => push('closed');
        t.after(() => socket.close());
        return {
            next: () => (came.length ? Promise.resolve(came.shift())
                : new Promise((then) => waiting.push(then))),
            send: (to, text) => socket.send(Buffer.concat([Buffer.from([0, 0, 0, to]), Buffer.from(text)])),
            tell: (what) => socket.send(typeof what === 'string' ? what : JSON.stringify(what)),
            close: () => socket.close(),
        };
    };
};

test('a host and its players reach each other, and hear who leaves', async (t) => {
    const connect = await serve(t);
    const host = connect('host');
    const { code, ice } = await host.next();
    assert.match(code, /^[A-Z2-9]{5}$/);
    assert.deepEqual(ice, ICE);
    const one = connect(`join=${code.toLowerCase()}`);
    assert.deepEqual(await one.next(), { code, ice });
    const two = connect(`join=${code}`);
    await two.next();

    one.send(0, 'from one');
    assert.deepEqual(await host.next(), [1, 'from one']);
    // Long enough for a longer header.
    two.send(0, 'x'.repeat(1200));
    assert.deepEqual(await host.next(), [2, 'x'.repeat(1200)]);
    host.send(2, 'y'.repeat(1200));
    host.send(1, 'to one');
    assert.deepEqual(await two.next(), [0, 'y'.repeat(1200)]);
    assert.deepEqual(await one.next(), [0, 'to one']);

    one.close();
    assert.deepEqual(await host.next(), [1, '']);
    host.close();
    assert.deepEqual(await two.next(), [0, '']);
    assert.equal(await two.next(), 'closed');
    const late = connect(`join=${code}`);
    assert.match((await late.next()).error, /no game/);
    assert.equal(await late.next(), 'closed');
});

test('what connects browsers directly goes between the host and a player, as text', async (t) => {
    const connect = await serve(t);
    const host = connect('host');
    const { code } = await host.next();
    const one = connect(`join=${code}`);
    const two = connect(`join=${code}`);
    await one.next();
    await two.next();

    const offer = { description: { type: 'offer', sdp: 'v=0' } };
    // Whom a player sends it to makes no difference: only the host is reached.
    two.tell({ to: 1, signal: offer });
    assert.deepEqual(await host.next(), { from: 2, signal: offer });
    host.tell({ to: 2, signal: { candidate: null } });
    assert.deepEqual(await two.next(), { from: 0, signal: { candidate: null } });
    // Neither what isn't a signal, nor a signal to nobody, nor to the host itself, gets through.
    host.tell('not JSON');
    host.tell({ to: 1 });
    host.tell({ to: 9, signal: 1 });
    host.tell({ to: 0, signal: 1 });
    host.tell({ to: 1, signal: 'last' });
    assert.deepEqual(await one.next(), { from: 0, signal: 'last' });
    // Datagrams are as before.
    one.send(0, 'still');
    assert.deepEqual(await host.next(), [1, 'still']);
});

test('the server can say which servers to find addresses with, or not to connect directly', async (t) => {
    const mine = [{ urls: 'stun:stun.example:3478' }];
    const host = (await serve(t, { ice: mine }))('host');
    assert.deepEqual((await host.next()).ice, mine);
    const none = (await serve(t, { ice: null }))('host');
    assert.equal((await none.next()).ice, undefined);
});

test('other sites and messages that are too long are turned away', async (t) => {
    const connect = await serve(t);
    assert.equal(await connect('host', 'http://elsewhere.example').next(), 'closed');
    const host = connect('host');
    await host.next();
    host.send(1, 'x'.repeat(3000));
    assert.equal(await host.next(), 'closed');
    const other = connect('host');
    await other.next();
    other.tell({ to: 1, signal: 'x'.repeat(3000) });
    assert.equal(await other.next(), 'closed');
});

test('a message that comes in parts is put together', async (t) => {
    const server = http.createServer();
    relay(server);
    await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
    t.after(() => server.close());
    const { port } = server.address();
    const raw = (query) => new Promise((then) => {
        http.get({
            host: '127.0.0.1', port, path: `/net?${query}`, headers: {
                origin: `http://127.0.0.1:${port}`, connection: 'Upgrade', upgrade: 'websocket',
                'sec-websocket-key': 'x',
            },
        }).on('upgrade', (_, socket, first) => then([socket, first]));
    });
    const came = (socket) => new Promise((then) => socket.once('data', then));
    const [host, first] = await raw('host');
    const { code } = JSON.parse((first.length ? first : await came(host)).subarray(2));
    const [one] = await raw(`join=${code}`);
    const part = (head, text) => Buffer.concat([
        Buffer.from([head, 0x80 | text.length, 0, 0, 0, 0]), Buffer.from(text),
    ]);
    const heard = came(host);
    // With a ping in the middle, which may be there.
    for (const piece of [part(0x02, '\0\0\0\0he'), part(0x89, ''), part(0x00, 'll'), part(0x80, 'o')]) {
        one.write(piece);
    }
    assert.deepEqual((await heard).subarray(2), Buffer.from('\0\0\0\x01hello'));
    // Going without a word is noticed too.
    const gone = came(host);
    one.destroy();
    assert.deepEqual((await gone).subarray(2), Buffer.from('\0\0\0\x01'));
    host.destroy();
});

test('the ring keeps the order, drops what does not fit, and goes round', () => {
    const memory = Ring.memory();
    const [writer, reader] = [new Ring(memory), new Ring(memory)];
    const target = new Uint8Array(1500);
    assert.deepEqual(reader.take(target, 1), { from: 0, length: NOTHING });
    for (let round = 0; round < 5; round++) {
        for (let n = 0; n < 600; n++) writer.put(n, new Uint8Array(1 + (n % 1200)).fill(n));
        for (let n = 0; n < 512; n++) {
            assert.deepEqual(reader.take(target, 1), { from: n, length: 1 + (n % 1200) });
            assert.equal(target[n % 1200], n & 255);
        }
        assert.equal(reader.take(target, 1).length, NOTHING);
    }
    writer.put(3, new Uint8Array());
    assert.deepEqual(reader.take(target, 1), { from: 3, length: GONE });
});
