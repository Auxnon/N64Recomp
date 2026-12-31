// The page's side of a game's sound: sound-worklet.mjs playing a SoundRing (sound-ring.mjs)
// that the game's threads write to.

import { SoundRing } from './sound-ring.mjs';

/**
 * Sound for `start`. Browsers only let a page start making sound when the player does
 * something, so call this from a click (or a key), before anything that waits.
 */
export function sound() {
    return { context: new AudioContext({ latencyHint: 'interactive' }), memory: SoundRing.memory() };
}

/** Starts playing `sound`'s ring; false if this browser won't. */
export async function play({ context, memory }) {
    try {
        await context.audioWorklet.addModule(new URL('./sound-worklet.mjs', import.meta.url));
        const node = new AudioWorkletNode(context, 'game-sound', {
            numberOfInputs: 0,
            outputChannelCount: [2],
            processorOptions: { memory },
        });
        node.connect(context.destination);
        await context.resume();
        return true;
    } catch (e) {
        console.warn('no sound:', e);
        return false;
    }
}
