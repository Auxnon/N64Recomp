// The renderer's worker: rust/recomp-web, built by wasm-pack into `renderer/`.
//
// It has its own memory, so it copies the game's for each task, while the game's graphics thread
// waits. It then draws while the game goes on, and takes the next task when it is done.

import init, { Renderer } from './renderer/recomp_web.js';
import { DRAW, TAKEN } from './renderer-messages.mjs';

onmessage = async ({ data }) => {
    const { canvas, memory, sync, bytes, pictures } = data;
    try {
        const own = await init();
        const renderer = await Renderer.create(canvas, bytes);
        const at = renderer.memory();
        const copy = (from, length) =>
            new Uint8Array(own.memory.buffer, at, length)
                .set(new Uint8Array(memory.buffer, from, length));
        const taken = () => {
            Atomics.add(sync, TAKEN, 1);
            Atomics.notify(sync, TAKEN);
        };

        let size = [canvas.width, canvas.height];
        let shown = 0;
        // Whether a task was drawn since a frame was last shown. If not, the game may have
        // written the frame itself.
        let drawn = false;
        const handle = async ({ kind, words, only_other_images, game, bytes }) => {
            if (kind === DRAW) {
                copy(game, bytes);
                taken();
                drawn = true;
                await renderer.draw(words, only_other_images);
                return;
            }
            if (!drawn) copy(game, bytes);
            taken();
            drawn = false;
            renderer.show(words, ...size);
            if (pictures.includes(shown)) {
                const picture = await renderer.picture(words, 640, 480);
                postMessage({ picture, frame: shown }, [picture.buffer]);
            }
            shown++;
        };
        // One after the other.
        let last = Promise.resolve();
        const failed = (e) => postMessage({ failed: String(e?.stack ?? e) });
        const listen = (port) => {
            port.onmessage = ({ data }) => { last = last.then(() => handle(data)).catch(failed); };
        };
        onmessage = ({ data }) => {
            if (data.port) listen(data.port);
            if (data.size) size = data.size;
        };
        postMessage({ ready: true });
    } catch (e) {
        postMessage({ failed: String(e?.stack ?? e) });
    }
};
