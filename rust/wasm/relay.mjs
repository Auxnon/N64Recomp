// Passes datagrams between browsers that play together: they can't use UDP, or listen.
//
// A browser connects by WebSocket to `<path>?host`, and is told the code of its new game, or to
// `<path>?join=<code>`. The answer is JSON: {code}, or {error} for the player to read. From then
// on a message is a player's number (4 bytes, big-endian) and a datagram: whom it is for, and
// when it arrives, whom it is from. The host's number is 0. No datagram: that player has left.
// Players only reach the host, and the host everyone.
//
// Text from then on is for direct.mjs, to connect browsers directly: JSON {to, signal} from the
// host, or {signal} from a player (to the host), arrives as {from, signal}. The answer's `ice`
// says which servers it may use to find its addresses, and without it, not to try.

import { createHash, randomInt } from 'node:crypto';

/** recomp-lockstep's `MAX_PACKET` and the number, and some. */
const MOST = 1400;
/** What may wait for a slow player before some of it is dropped, as a network would. */
const MOST_WAITING = 64 * 1024;
const MOST_GAMES = 1000;
/** With the host, and room for one who comes back before the game has noticed them leave. */
const MOST_PLAYERS = 8;
/** Without letters and digits that look alike. */
const LETTERS = 'ABCDEFGHJKMNPQRSTUVWXYZ23456789';
const CODE_LENGTH = 5;
/** Networks forget connections with nothing on them. */
const PING_EVERY = 20_000;
/** Where browsers may learn their public addresses: the site is behind Cloudflare already. */
export const ICE = [{ urls: 'stun:stun.cloudflare.com:3478' }];

const [MORE, TEXT, BINARY, CLOSE, PING, PONG] = [0, 1, 2, 8, 9, 10];

/** The server's side of a WebSocket, for small messages. */
class Connection {
    constructor(socket) {
        this.socket = socket;
        this.rest = Buffer.alloc(0);
        /** The kind and the parts so far of a message that comes in several. */
        this.partial = null;
        this.closed = false;
        this.answered = true;
        this.onmessage = this.ontext = this.onclose = () => {};
        socket.setNoDelay(true);
        socket.setTimeout(0);
        socket.on('data', (data) => this.read(data));
        socket.on('error', () => {});
        // node:http leaves its side open when the other one goes, as when a browser is killed.
        socket.on('end', () => this.end());
        socket.on('close', () => this.end());
        this.pings = setInterval(() => {
            if (!this.answered) return this.end();
            this.answered = false;
            this.write(PING, Buffer.alloc(0));
        }, PING_EVERY);
    }

    end() {
        if (this.closed) return;
        this.closed = true;
        clearInterval(this.pings);
        this.socket.destroySoon();
        this.onclose();
    }

    write(kind, bytes) {
        if (this.closed) return;
        const head = bytes.length < 126
            ? Buffer.from([0x80 | kind, bytes.length])
            : Buffer.from([0x80 | kind, 126, bytes.length >> 8, bytes.length & 255]);
        this.socket.write(Buffer.concat([head, bytes]));
    }

    tell(answer) {
        this.write(TEXT, Buffer.from(JSON.stringify(answer)));
    }

    /** What direct.mjs says to this one's. */
    signal(from, signal) {
        if (this.socket.writableLength <= MOST_WAITING) this.tell({ from, signal });
    }

    send(from, bytes) {
        // That someone left is never dropped.
        if (bytes.length > 0 && this.socket.writableLength > MOST_WAITING) return;
        const number = Buffer.alloc(4);
        number.writeUInt32BE(from);
        this.write(BINARY, Buffer.concat([number, bytes]));
    }

    close() {
        this.write(CLOSE, Buffer.from([1000 >> 8, 1000 & 255]));
        this.end();
    }

    read(data) {
        this.rest = Buffer.concat([this.rest, data]);
        while (!this.closed && this.rest.length >= 2) {
            const last = (this.rest[0] & 0x80) !== 0;
            const kind = this.rest[0] & 15;
            let length = this.rest[1] & 127;
            let at = 2;
            if (length === 126) {
                if (this.rest.length < 4) return;
                length = this.rest.readUInt16BE(2);
                at = 4;
            }
            // Browsers always mask theirs, and no extension was agreed on.
            const fine = (this.rest[0] & 0x70) === 0 && this.rest[1] & 0x80 && length <= MOST;
            if (!fine) return this.end();
            if (this.rest.length < at + 4 + length) return;
            const mask = this.rest.subarray(at, at + 4);
            const bytes = Buffer.from(this.rest.subarray(at + 4, at + 4 + length));
            for (let i = 0; i < length; i++) bytes[i] ^= mask[i & 3];
            this.rest = this.rest.subarray(at + 4 + length);
            if (kind === CLOSE) return this.close();
            if (kind === PING) this.write(PONG, bytes);
            if (kind === PONG) this.answered = true;
            if (kind > BINARY) continue;
            // A proxy on the way may have split it.
            if ((kind === MORE) !== (this.partial !== null)) return this.end();
            const parts = this.partial?.parts ?? [];
            const whole = this.partial?.kind ?? kind;
            parts.push(bytes);
            if (parts.reduce((sum, part) => sum + part.length, 0) > MOST) return this.end();
            this.partial = last ? null : { kind: whole, parts };
            if (last && whole === BINARY) this.onmessage(Buffer.concat(parts));
            if (last && whole === TEXT) this.ontext(Buffer.concat(parts).toString());
        }
    }
}

/**
 * Has `server` (node:http's) pass datagrams on at `path`, for the requests that are `allowed`.
 * `ice` is what browsers are told to use to connect directly (RTCIceServers), or null if not to.
 */
export function relay(server, { path = '/net', allowed = () => true, ice = ICE } = {}) {
    /** By code: the players by number. */
    const games = new Map();
    const nothing = Buffer.alloc(0);
    const answer = (code) => (ice ? { code, ice } : { code });
    /** A signal from direct.mjs, or null. */
    const signal = (text) => {
        try {
            const message = JSON.parse(text);
            return message?.signal !== undefined ? message : null;
        } catch {
            return null;
        }
    };

    const newCode = () => {
        for (;;) {
            const code = Array.from({ length: CODE_LENGTH }, () => LETTERS[randomInt(LETTERS.length)])
                .join('');
            if (!games.has(code)) return code;
        }
    };

    const host = (connection) => {
        if (games.size >= MOST_GAMES) {
            connection.tell({ error: 'The server is full.' });
            return connection.close();
        }
        const code = newCode();
        const players = new Map([[0, connection]]);
        games.set(code, { players, next: 1 });
        connection.onmessage = (message) => {
            const to = message.length > 4 ? message.readUInt32BE(0) : 0;
            if (to !== 0) players.get(to)?.send(0, message.subarray(4));
        };
        connection.ontext = (text) => {
            const message = signal(text);
            if (message && message.to !== 0) players.get(message.to)?.signal(0, message.signal);
        };
        connection.onclose = () => {
            games.delete(code);
            players.delete(0);
            for (const player of players.values()) {
                player.send(0, nothing);
                player.close();
            }
        };
        connection.tell(answer(code));
    };

    const join = (connection, code) => {
        const game = games.get(code);
        const problem = !game ? `There is no game ${code}.`
            : game.players.size >= MOST_PLAYERS || game.next > 0xFFFF ? 'That game is full.' : null;
        if (problem) {
            connection.tell({ error: problem });
            return connection.close();
        }
        const { players } = game;
        const number = game.next++;
        players.set(number, connection);
        connection.onmessage = (message) => {
            if (message.length > 4) players.get(0)?.send(number, message.subarray(4));
        };
        connection.ontext = (text) => {
            const message = signal(text);
            if (message) players.get(0)?.signal(number, message.signal);
        };
        connection.onclose = () => {
            players.delete(number);
            players.get(0)?.send(number, nothing);
        };
        connection.tell(answer(code));
    };

    server.on('upgrade', (request, socket, first) => {
        socket.on('error', () => {});
        let url, origin;
        try {
            url = new URL(request.url, 'http://localhost');
            origin = new URL(request.headers.origin).host;
        } catch {
            return socket.destroy();
        }
        const key = request.headers['sec-websocket-key'];
        // Not for other sites' pages.
        const own = origin === request.headers.host && allowed(request);
        if (url.pathname !== path || !key || !own) {
            return socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n');
        }
        const accept = createHash('sha1')
            .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
        socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n'
            + `Connection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
        const connection = new Connection(socket);
        if (url.searchParams.has('host')) host(connection);
        else join(connection, (url.searchParams.get('join') ?? '').trim().toUpperCase());
        connection.read(first);
    });
}
