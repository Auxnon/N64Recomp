// The worker that connects a game to its other players, through relay.mjs on the server.

import { Ring } from './net-ring.mjs';

/** Rather than send late, drop: the game sends everything again until it is confirmed. */
const MOST_WAITING = 64 * 1024;

onmessage = ({ data: { url, memory } }) => {
    const ring = new Ring(memory);
    const others = new Set();
    const nothing = new Uint8Array();
    const socket = new WebSocket(url);
    socket.binaryType = 'arraybuffer';
    let open = false;

    socket.onmessage = ({ data }) => {
        if (typeof data === 'string') {
            // Which game this is, or why not.
            const answer = JSON.parse(data);
            open = answer.code !== undefined;
            postMessage(answer);
            return;
        }
        const from = new DataView(data).getUint32(0);
        const bytes = new Uint8Array(data, 4);
        if (bytes.length === 0) others.delete(from);
        else others.add(from);
        ring.put(from, bytes);
    };
    socket.onclose = () => {
        for (const player of others) ring.put(player, nothing);
        postMessage(open ? { lost: true } : { error: 'The server for playing together can\'t be reached.' });
    };

    // From the game's threads (page.mjs gives each a port).
    onmessage = ({ data: { port } }) => {
        port.onmessage = ({ data: { to, bytes } }) => {
            if (socket.readyState !== WebSocket.OPEN) return;
            if (socket.bufferedAmount > MOST_WAITING) return;
            const message = new Uint8Array(4 + bytes.length);
            new DataView(message.buffer).setUint32(0, to);
            message.set(bytes, 4);
            socket.send(message);
        };
    };
};
