// Plays what a game writes to a SoundRing (sound-ring.mjs), at the sound card's rate: an
// AudioWorklet, which sound.mjs adds to the page.

import { SoundRing } from './sound-ring.mjs';

/** Seconds of sound to have waiting before playing, at the start and after running dry, so that
    a frame that comes a little late leaves a gap once instead of crackling. */
const READY = 0.04;
/** Seconds of sound to keep waiting. The game's clock and the sound card's drift apart a little,
    so playback goes up to 0.5% faster when more waits, and slower when less does: too little to
    hear, and enough that it never runs dry or piles up for that reason. */
const KEEP = 0.06;
const MOST_CHANGE = 0.005;

class GameSound extends AudioWorkletProcessor {
    constructor({ processorOptions }) {
        super();
        this.ring = new SoundRing(processorOptions.memory);
        this.playing = false;
        // How far (0 to 1) playback is from `before` to `after`, which are game frames.
        this.between = 0;
        this.before = [0, 0];
        this.after = [0, 0];
    }

    process(inputs, [output]) {
        const [left, right = left] = output;
        const rate = this.ring.rate();
        if (!this.playing && rate > 0 && this.ring.waiting() >= rate * READY) this.playing = true;
        const keep = rate * KEEP;
        const change = Math.max(-1, Math.min(1, (this.ring.waiting() - keep) / keep)) * MOST_CHANGE;
        const step = (rate / sampleRate) * (1 + change);
        for (let i = 0; i < left.length; i++) {
            if (!this.playing) {
                left[i] = right[i] = 0;
                continue;
            }
            this.between += step;
            while (this.between >= 1) {
                this.between -= 1;
                this.before = this.after;
                if (this.ring.waiting() > 0) {
                    this.after = this.ring.read();
                } else {
                    this.after = [0, 0];
                    this.playing = false;
                }
            }
            const t = this.between;
            left[i] = this.before[0] + (this.after[0] - this.before[0]) * t;
            right[i] = this.before[1] + (this.after[1] - this.before[1]) * t;
        }
        return true;
    }
}

registerProcessor('game-sound', GameSound);
