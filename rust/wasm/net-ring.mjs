// Datagrams from the network's worker (net.mjs) to the game's netplay thread (thread.mjs), which
// can't get messages while it runs: a ring in shared memory, for one writer and one reader.

/** How many it holds. Like any network, it drops what comes when it is full. */
const SLOTS = 512;
/** recomp-lockstep's `MAX_PACKET`, and some. */
const MOST = 1280;
const SLOT = 8 + MOST;
const [WRITTEN, READ] = [0, 1];
const HEAD = 8;

/** What `take` returns, as recomp-runtime's `web.rs` has it. */
export const NOTHING = -1;
export const GONE = -2;

export class Ring {
    static memory() {
        return new SharedArrayBuffer(HEAD + SLOTS * SLOT);
    }

    constructor(memory) {
        this.counts = new Int32Array(memory, 0, 2);
        this.memory = memory;
    }

    slot(n) {
        const at = HEAD + ((n >>> 0) % SLOTS) * SLOT;
        return [new Int32Array(this.memory, at, 2), new Uint8Array(this.memory, at + 8, MOST)];
    }

    /** A datagram from player `from`; an empty one says that they are gone. */
    put(from, bytes) {
        const written = Atomics.load(this.counts, WRITTEN);
        if (written - Atomics.load(this.counts, READ) >= SLOTS || bytes.length > MOST) return;
        const [head, data] = this.slot(written);
        head[0] = from;
        head[1] = bytes.length;
        data.set(bytes);
        Atomics.store(this.counts, WRITTEN, written + 1);
        Atomics.notify(this.counts, WRITTEN);
    }

    /** Waits up to `ms` for one. `target` gets as much of it as fits. */
    take(target, ms) {
        const read = Atomics.load(this.counts, READ);
        if (Atomics.load(this.counts, WRITTEN) === read) {
            Atomics.wait(this.counts, WRITTEN, read, ms);
            if (Atomics.load(this.counts, WRITTEN) === read) return { from: 0, length: NOTHING };
        }
        const [head, data] = this.slot(read);
        const [from, bytes] = head;
        const length = Math.min(bytes, target.length);
        target.set(data.subarray(0, length));
        Atomics.store(this.counts, READ, read + 1);
        return { from, length: bytes === 0 ? GONE : length };
    }
}
