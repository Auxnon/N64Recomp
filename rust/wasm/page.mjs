// Runs a recompiled game in a browser page.
//
// The page must be cross-origin isolated (serve.mjs sends the headers for it): the game's threads
// are workers that share its memory.

import { Files } from './files.mjs';
import { INPUT_WORDS, watchInput } from './input.mjs';

const PAGE = 65536;
/** The most memory the program may use, as Rust links it by default. */
const MOST_PAGES = 2 ** 30 / PAGE;
const FIRST_PAGES = 2 ** 25 / PAGE;
/** What the renderer copies of the game's memory: all that an N64 has. */
const GAME_MEMORY = 8 * 2 ** 20;
/** For files the game writes. */
const FILE_SPACE = 64 * 2 ** 20;

/** Why this browser can't run games, or null. */
export async function missing() {
    if (!globalThis.crossOriginIsolated) {
        return 'This page was sent without the headers that let it use threads.';
    }
    if (!navigator.gpu) return 'This browser has no WebGPU.';
    // The browser may just be restarting what draws for it.
    for (let tries = 0; tries < 10; tries++) {
        if (await navigator.gpu.requestAdapter()) return null;
        await new Promise((later) => setTimeout(later, 300));
    }
    return 'This browser can\'t use the graphics card.';
}

/**
 * Starts a game. `options`:
 *
 *   program     the game, a compiled WebAssembly.Module
 *   canvas      what it draws on
 *   files       {path: Uint8Array} to begin with
 *   args, env   {name: value} for `env`
 *   print       gets each line it prints
 *   message     gets each message for the player
 *   exited      gets its status when it ends
 *   pictures    frames that `picture` gets as (frame, 640x480 RGBA), for tests
 *
 * Returns its files (files.mjs), and `resize(width, height)` for the canvas, in its own pixels.
 */
export async function start(options) {
    const { print = console.log, message = alert, exited = () => {} } = options;
    const contents = Object.entries(options.files ?? {});
    const size = contents.reduce((sum, [, bytes]) => sum + bytes.length + 8, 0);
    const fileMemory = Files.memory(size + FILE_SPACE);
    const files = new Files(fileMemory);
    for (const [path, bytes] of contents) files.put(path, bytes);

    const workers = new Set();
    let ended = false;
    const input = new Int32Array(new SharedArrayBuffer(INPUT_WORDS * 4));
    const stopInput = watchInput(input, print);
    const end = (status) => {
        if (ended) return;
        ended = true;
        stopInput();
        for (const worker of workers) worker.terminate();
        exited(status);
    };
    const broken = (what) => {
        print(what);
        end(134);
    };
    const add = (name) => {
        const worker = new Worker(new URL(name, import.meta.url), { type: 'module' });
        workers.add(worker);
        worker.onerror = (e) => broken(`${name}: ${e.message} (${e.filename}:${e.lineno})`);
        return worker;
    };

    const memory = new WebAssembly.Memory({
        initial: FIRST_PAGES, maximum: MOST_PAGES, shared: true,
    });
    const sync = new Int32Array(new SharedArrayBuffer(8));
    const renderer = add('./renderer.mjs');
    await new Promise((ready) => {
        renderer.onmessage = ({ data }) => {
            if (data.ready) ready();
            if (data.picture) options.picture?.(data.frame, data.picture);
            if (data.failed) {
                broken(`the renderer failed: ${data.failed}`);
                ready();
            }
        };
        const canvas = options.canvas.transferControlToOffscreen();
        const pictures = options.pictures ?? [];
        renderer.postMessage({ canvas, memory, sync, bytes: GAME_MEMORY, pictures }, [canvas]);
    });

    const shared = {
        module: options.program,
        memory,
        sync,
        input,
        fileMemory,
        threads: new Int32Array(new SharedArrayBuffer(4)),
        args: ['game', ...options.args ?? []],
        env: Object.entries(options.env ?? {}).map(([name, value]) => `${name}=${value}`),
        start: performance.timeOrigin,
    };
    const startThread = (thread) => {
        if (ended) return;
        const worker = add('./thread.mjs');
        worker.onmessage = ({ data }) => {
            if (data.start) startThread(data.start);
            if (data.print !== undefined) print(data.print);
            if (data.message !== undefined) message(data.message);
            if (data.exit !== undefined) end(data.exit);
            if (data.ended) {
                worker.terminate();
                workers.delete(worker);
            }
        };
        const { port1, port2 } = new MessageChannel();
        renderer.postMessage({ port: port1 }, [port1]);
        worker.postMessage({ ...shared, thread, renderer: port2 }, [port2]);
    };
    startThread(null);

    return {
        files,
        resize: (width, height) => renderer.postMessage({ size: [width, height] }),
    };
}
