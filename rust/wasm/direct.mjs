// Lets the browsers in a game reach each other directly (WebRTC), where their networks allow it,
// rather than through the server: in the page, since workers can't have RTCPeerConnections.
//
// Each player offers the host a data channel that acts like UDP (unordered, never sent again):
// the offer, answer and addresses go through the relay (relay.mjs), as text. Until it is open,
// and from whenever it fails, goes quiet or closes, everything goes through the relay as before.
// net.mjs chooses for each datagram, so the game never knows.
//
// Only the host is ever connected to, as with the relay. The addresses that the other side
// learns may include this network's public one: the server's `ICE_SERVERS` can turn it off.
// So can `direct=off` in the page's address, for tests.

/** If it hasn't opened by then, it won't. */
const GIVE_UP = 15_000;
/** The game sends many times a second: a way with nothing on it for this long is gone. Well
    under the 5 s after which recomp-lockstep takes a player to have left. */
const QUIET = 2_000;
/** After a way is lost, a player tries again this much later, this many times in all. */
const RETRY = 10_000;
const MOST_TRIES = 3;
/** The game's own lines about players joining go first, for as long as they are shown. */
const NEWS_AFTER = 7_000;
/** relay.mjs's longest message. */
const MOST_SIGNAL = 1400;
/** Rather than send late, drop, as net.mjs does. */
const MOST_WAITING = 64 * 1024;

/**
 * Has the player with the net worker `worker` (net.mjs) reach the host directly, or if it is the
 * host (`host`), lets the others. `ice` are the RTCIceServers, or null not to. `news` gets a line
 * for the player when a way changes. Returns {peers, close()}, and for tests drop(number) and
 * mute(number): as if that way closed, or went quiet from here.
 */
export function direct(worker, { host, ice, news = () => {} }) {
    const { port1: port, port2 } = new MessageChannel();
    worker.postMessage({ direct: port2 }, [port2]);
    const off = ice == null || typeof RTCPeerConnection === 'undefined'
        || new URLSearchParams(globalThis.location?.search).get('direct') === 'off';
    /** By the relay's number: {pc, channel, open, done, heard, longest, ...}. */
    const peers = new Map();
    const name = (number) => (host ? `player ${number} (the relay's number)` : 'the host');
    const whom = host ? 'a player' : 'the host';
    let tries = 0;
    let lost = false;

    const signal = (to, signal) => {
        const text = JSON.stringify({ to, signal });
        if (text.length <= MOST_SIGNAL) port.postMessage({ to, signal });
        else console.warn(`[direct] a signal of ${text.length} bytes is too long for the relay`);
    };

    /** `why` is for the console; 'gone' if the relay says so, and there is nothing to tell. */
    const close = (number, why, { fromThem = false } = {}) => {
        const peer = peers.get(number);
        if (!peer || peer.done) return;
        peer.done = true;
        clearTimeout(peer.giveUp);
        clearTimeout(peer.told);
        peers.delete(number);
        port.postMessage({ closed: number });
        peer.channel?.close();
        peer.pc.close();
        if (why === 'gone') return;
        // Their side may not hear it otherwise, if the way is what failed.
        if (!fromThem) signal(number, { bye: true });
        console.info(`[direct] ${name(number)}: through the server (${why})`);
        news(peer.open ? `The direct connection to ${whom} is lost: playing through the server.`
            : `Playing with ${whom} through the server.`);
        if (!host && !lost && tries < MOST_TRIES) setTimeout(() => lost || offer(), RETRY);
    };

    const wire = (number, peer, channel) => {
        peer.channel = channel;
        channel.binaryType = 'arraybuffer';
        channel.onopen = () => {
            if (peer.done) return;
            peer.open = true;
            peer.heard = performance.now();
            clearTimeout(peer.giveUp);
            port.postMessage({ open: number });
            console.info(`[direct] ${name(number)}: direct`);
            peer.told = setTimeout(() => news(`Connected to ${whom} directly.`), NEWS_AFTER);
        };
        channel.onclose = () => close(number, 'it closed');
        channel.onmessage = ({ data }) => {
            if (typeof data === 'string') return;
            const now = performance.now();
            peer.longest = Math.max(peer.longest, now - peer.heard);
            peer.heard = now;
            port.postMessage({ from: number, bytes: new Uint8Array(data) }, [data]);
        };
    };

    const peer = (number) => {
        const pc = new RTCPeerConnection({ iceServers: ice });
        const peer = {
            pc, channel: null, open: false, done: false, muted: false, heard: 0, longest: 0,
            queue: Promise.resolve(),
        };
        peers.set(number, peer);
        pc.onicecandidate = ({ candidate }) => {
            if (candidate) signal(number, { candidate: candidate.toJSON() });
        };
        pc.onconnectionstatechange = () => {
            if (pc.connectionState === 'failed') close(number, 'no way was found');
        };
        peer.giveUp = setTimeout(() => close(number, 'no answer in time'), GIVE_UP);
        return peer;
    };

    const failed = (number) => (e) => close(number, `${e.name}: ${e.message}`);

    const heard = (from, { description, candidate, bye }) => {
        if (bye) return close(from, 'their side closed it', { fromThem: true });
        if (host && description?.type === 'offer') {
            // Again, after a way was lost: the old one is of no use.
            close(from, 'gone');
            const fresh = peer(from);
            fresh.pc.ondatachannel = ({ channel }) => wire(from, fresh, channel);
        }
        const them = peers.get(from);
        if (!them) return;
        // In the order they came: the addresses need the description first.
        them.queue = them.queue.then(async () => {
            if (them.done) return;
            if (description) {
                await them.pc.setRemoteDescription(description);
                if (description.type === 'offer') {
                    await them.pc.setLocalDescription();
                    signal(from, { description: them.pc.localDescription.toJSON() });
                }
            }
            if (candidate) await them.pc.addIceCandidate(candidate);
        }).catch(failed(from));
    };

    /** A player's, to the host. */
    const offer = () => {
        tries++;
        const them = peer(0);
        wire(0, them, them.pc.createDataChannel('game', { ordered: false, maxRetransmits: 0 }));
        them.queue = them.pc.setLocalDescription()
            .then(() => signal(0, { description: them.pc.localDescription.toJSON() }))
            .catch(failed(0));
    };

    port.onmessage = ({ data }) => {
        if (data.bytes) {
            const peer = peers.get(data.to);
            const channel = peer?.channel;
            if (channel?.readyState !== 'open') return port.postMessage({ closed: data.to });
            if (channel.bufferedAmount <= MOST_WAITING && !peer.muted) channel.send(data.bytes);
        }
        if (data.signal && !off) heard(data.from, data.signal);
        if (data.gone !== undefined) close(data.gone, 'gone');
        if (data.lost) {
            lost = true;
            for (const number of [...peers.keys()]) close(number, 'gone');
        }
    };

    const quiet = setInterval(() => {
        const now = performance.now();
        for (const [number, peer] of peers) {
            if (peer.open && now - peer.heard > QUIET) close(number, `nothing came for ${QUIET} ms`);
        }
    }, QUIET / 4);

    if (off) {
        clearInterval(quiet);
        console.info('[direct] off: everything goes through the server');
    } else if (!host) {
        offer();
    }

    const controls = {
        peers,
        close: () => {
            lost = true;
            clearInterval(quiet);
            for (const number of [...peers.keys()]) close(number, 'gone');
        },
        drop: (number) => close(number, 'dropped for a test'),
        mute: (number) => {
            const peer = peers.get(number);
            if (peer) peer.muted = true;
        },
    };
    if (globalThis.test) globalThis.test.direct = controls;
    return controls;
}
