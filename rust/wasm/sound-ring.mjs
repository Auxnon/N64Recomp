// Sound from the game to the page's AudioWorklet (sound-worklet.mjs), in shared memory: a game
// thread writes 16-bit stereo frames, and the worklet reads them. One writes and one reads, so
// the two counts are all the locking there is.

const WRITTEN = 0;
const READ = 1;
/** The writer's frames per second. */
const RATE = 2;
const HEADER = 4;
/** Frames the ring holds: over a second at the game's 22,050 a second. */
const FRAMES = 32768;
/** The most sound waiting, in seconds. More is dropped, so a game that runs ahead of the sound
    card, or catches up after a pause, isn't heard later and later. */
const MOST_WAITING = 0.15;

export class SoundRing {
    static memory() {
        return new SharedArrayBuffer(HEADER * 4 + FRAMES * 4);
    }

    constructor(memory) {
        this.counts = new Int32Array(memory, 0, HEADER);
        this.samples = new Int16Array(memory, HEADER * 4, FRAMES * 2);
    }

    /** Frames written and not yet read. */
    waiting() {
        return (Atomics.load(this.counts, WRITTEN) - Atomics.load(this.counts, READ)) | 0;
    }

    rate() {
        return Atomics.load(this.counts, RATE);
    }

    /** Adds interleaved left and right samples, at `rate` frames a second, unless there is
        enough waiting already. */
    write(samples, rate) {
        Atomics.store(this.counts, RATE, rate);
        const frames = samples.length / 2;
        if (this.waiting() + frames > Math.min(FRAMES, rate * MOST_WAITING)) return;
        let at = Atomics.load(this.counts, WRITTEN);
        for (let i = 0; i < frames; i++, at = (at + 1) | 0) {
            const slot = (at & (FRAMES - 1)) * 2;
            this.samples[slot] = samples[2 * i];
            this.samples[slot + 1] = samples[2 * i + 1];
        }
        Atomics.store(this.counts, WRITTEN, at);
    }

    /** The next frame, as [left, right] from -1 to 1. Only when something is waiting. */
    read() {
        const at = Atomics.load(this.counts, READ);
        const slot = (at & (FRAMES - 1)) * 2;
        const frame = [this.samples[slot] / 32768, this.samples[slot + 1] / 32768];
        Atomics.store(this.counts, READ, (at + 1) | 0);
        return frame;
    }
}
