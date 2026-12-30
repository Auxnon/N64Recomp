// node --test rust/wasm/*.test.mjs

import assert from 'node:assert';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import zlib from 'node:zlib';

import { site } from './site.mjs';

const serve = async (t, options) => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'site-'));
    fs.writeFileSync(path.join(folder, 'index.html'), 'the page');
    fs.writeFileSync(path.join(folder, 'game.wasm'), 'the game');
    fs.writeFileSync(path.join(folder, 'game.wasm.br'), zlib.brotliCompressSync('the game'));
    const server = site(folder, { wrong: 1, ...options });
    await new Promise((ready) => server.listen(0, '127.0.0.1', ready));
    t.after(() => {
        server.close();
        server.closeAllConnections();
        fs.rmSync(folder, { recursive: true });
    });
    const { port } = server.address();
    const ask = (url, { method = 'GET', body, ...headers } = {}) => new Promise((then, fail) => {
        const request = http.request({ port, path: url, method, headers }, (response) => {
            const parts = [];
            response.on('data', (part) => parts.push(part)).on('end', () => then({
                status: response.statusCode, headers: response.headers, body: Buffer.concat(parts),
            }));
        }).on('error', fail);
        request.on('upgrade', (response, socket) => {
            socket.destroy();
            then({ status: response.statusCode });
        });
        request.end(body);
    });
    return ask;
};
const OUTSIDE = 'game.example';
const socket = (host, cookie = '') => ({
    host, cookie, origin: `https://${host}`, connection: 'Upgrade', upgrade: 'websocket',
    'sec-websocket-key': 'x', 'sec-websocket-version': '13',
});

test('without an access code, only this machine is let in', async (t) => {
    const ask = await serve(t);
    assert.equal((await ask('/', { host: 'localhost:8064' })).body.toString(), 'the page');
    for (const url of ['/', '/game.wasm', '/?join=X']) {
        assert.equal((await ask(url, { host: OUTSIDE })).status, 403);
    }
    assert.equal((await ask('/', { host: OUTSIDE, method: 'POST', body: 'code=' })).status, 405);
    assert.equal((await ask('/net?host', socket(OUTSIDE))).status, 403);
    assert.equal((await ask('/net?host', socket('localhost'))).status, 101);
});

test('with one, everything needs it', async (t) => {
    const ask = await serve(t, { code: 'open sesame' });
    for (const host of [OUTSIDE, 'localhost']) {
        for (const url of ['/', '/game.wasm', '/index.html', '/nothing']) {
            const { status, body } = await ask(url, { host });
            assert.equal(status, 401);
            assert.ok(!/the (page|game)/.test(body), url);
        }
        assert.equal((await ask('/net?host', socket(host))).status, 403);
    }
    const give = (code) => ask('/?join=ABCDE', {
        host: OUTSIDE, method: 'POST', body: new URLSearchParams({ code }).toString(),
    });
    assert.equal((await give('open says me')).status, 401);
    assert.equal((await give('')).status, 401);
    const right = await give('open sesame');
    assert.deepEqual([right.status, right.headers.location], [303, '/?join=ABCDE']);
    const [set] = right.headers['set-cookie'];
    assert.match(set, /; HttpOnly; SameSite=Lax; Secure$/);
    assert.ok(!set.includes('sesame'));
    const cookie = set.split(';')[0];
    assert.equal((await ask('/', { host: OUTSIDE, cookie })).body.toString(), 'the page');
    assert.equal((await ask('/', { host: OUTSIDE, cookie: `${cookie}0` })).status, 401);
    assert.equal((await ask('/net?host', socket(OUTSIDE, `a=b; ${cookie}`))).status, 101);
    const open = await ask('/?join=ABCDE', { host: OUTSIDE, 'x-forwarded-proto': 'http' });
    assert.deepEqual([open.status, open.headers.location], [308, `https://${OUTSIDE}/?join=ABCDE`]);
});

test('files are compressed where there is a compressed one, and sent once', async (t) => {
    const ask = await serve(t);
    const host = 'localhost';
    const plain = await ask('/game.wasm', { host });
    assert.equal(plain.body.toString(), 'the game');
    assert.equal(plain.headers['content-type'], 'application/wasm');
    assert.equal(plain.headers['cross-origin-embedder-policy'], 'require-corp');
    const small = await ask('/game.wasm', { host, 'accept-encoding': 'gzip, br' });
    assert.equal(small.headers['content-encoding'], 'br');
    assert.equal(zlib.brotliDecompressSync(small.body).toString(), 'the game');
    const again = await ask('/game.wasm', {
        host, 'accept-encoding': 'gzip, br', 'if-none-match': small.headers.etag,
    });
    assert.deepEqual([again.status, again.body.length], [304, 0]);
    assert.notEqual(small.headers.etag, plain.headers.etag);
    for (const url of ['/../site.mjs', '/%2e%2e/%2e%2e/etc/passwd', '/%', '/renderer/']) {
        assert.equal((await ask(url, { host })).status, 404, url);
    }
});
