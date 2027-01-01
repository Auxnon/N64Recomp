// The worker that connects a game to its other players, through relay.mjs on the server, or
// directly where direct.mjs has made a way: which is used for a player is the only difference.

import { Ring } from './net-ring.mjs';

/** Rather than send late, drop: the game sends everything again until it is confirmed. */
const MOST_WAITING = 64 * 1024;
/** If nothing has come directly for this long (ms), the way may be gone: send both ways. */
const STALE = 500;
/** Messages for direct.mjs before it is there. */
const MOST_EARLY = 32;

onmessage = ({ data: { url, memory } }) => {
    const ring = new Ring(memory);
    const others = new Set();
    /** Numbers the relay has said are gone: they are never given again. */
    const gone = new Set();
    /** The players reached directly, and when something last came from each that way. */
    const direct = new Set();
    const heard = new Map();
    const nothing = new Uint8Array();
    const socket = new WebSocket(url);
    socket.binaryType = 'arraybuffer';
    let open = false;
    /** To direct.mjs, in the page, and what came for it before. */
    let page = null;
    const early = [];
    const toPage = (message) => {
        if (page) page.postMessage(message);
        else if (early.length < MOST_EARLY) early.push(message);
    };

    const arrived = (from, bytes) => {
        if (bytes.length === 0) {
            others.delete(from);
            gone.add(from);
            direct.delete(from);
            toPage({ gone: from });
        } else {
            others.add(from);
        }
        ring.put(from, bytes);
    };

    socket.onmessage = ({ data }) => {
        if (typeof data === 'string') {
            const answer = JSON.parse(data);
            if (answer.signal !== undefined) return toPage(answer);
            // Which game this is, or why not.
            open = answer.code !== undefined;
            postMessage(answer);
            return;
        }
        arrived(new DataView(data).getUint32(0), new Uint8Array(data, 4));
    };
    socket.onclose = () => {
        for (const player of others) ring.put(player, nothing);
        toPage({ lost: true });
        postMessage(open ? { lost: true } : { error: 'The server for playing together can\'t be reached.' });
    };

    const fromPage = ({ data }) => {
        if (data.signal !== undefined && socket.readyState === WebSocket.OPEN) {
            socket.send(JSON.stringify({ to: data.to, signal: data.signal }));
        }
        if (data.open !== undefined) {
            direct.add(data.open);
            heard.set(data.open, performance.now());
        }
        if (data.closed !== undefined) direct.delete(data.closed);
        // Only the relay says that someone has gone, or lets a number come back.
        if (data.bytes?.length > 0 && !gone.has(data.from)) {
            heard.set(data.from, performance.now());
            arrived(data.from, data.bytes);
        }
    };

    const relay = (to, bytes) => {
        if (socket.readyState !== WebSocket.OPEN) return;
        if (socket.bufferedAmount > MOST_WAITING) return;
        const message = new Uint8Array(4 + bytes.length);
        new DataView(message.buffer).setUint32(0, to);
        message.set(bytes, 4);
        socket.send(message);
    };

    // From the game's threads (page.mjs gives each a port), and direct.mjs.
    onmessage = ({ data }) => {
        if (data.direct) {
            page = data.direct;
            page.onmessage = fromPage;
            for (const message of early.splice(0)) page.postMessage(message);
        }
        if (!data.port) return;
        data.port.onmessage = ({ data: { to, bytes } }) => {
            const directly = direct.has(to);
            if (!directly || performance.now() - heard.get(to) > STALE) relay(to, bytes);
            if (directly) page.postMessage({ to, bytes }, [bytes.buffer]);
        };
    };
};
