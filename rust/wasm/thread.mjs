// One thread of a game in a browser: a worker that page.mjs starts for it.

import { Files } from './files.mjs';
import { NOTHING, Ring } from './net-ring.mjs';
import { DRAW, SHOW, TAKEN, SENT } from './renderer-messages.mjs';
import { SoundRing } from './sound-ring.mjs';
import { wasi } from './wasi.mjs';

onmessage = ({ data }) => {
    const { module, memory, threads, fileMemory, args, env, start, thread } = data;
    const { renderer, sync, input, net, netMemory, soundMemory } = data;

    // Lines are printed whole.
    const partial = ['', '', ''];
    const files = new Files(fileMemory, (fd, bytes) => {
        const lines = (partial[fd] + new TextDecoder().decode(bytes)).split('\n');
        partial[fd] = lines.pop();
        for (const line of lines) postMessage({ print: line });
    });
    const sleepForever = () => {
        for (;;) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);
    };

    /** Gives the renderer something to do, and waits until it has taken it: `Renderer` in
        renderer.mjs says when. */
    const tell = (kind, words, count, only_other_images, game, bytes) => {
        const n = Atomics.add(sync, SENT, 1) + 1;
        renderer.postMessage({
            kind, n, only_other_images, game, bytes,
            words: new Uint32Array(memory.buffer, words, count).slice(),
        });
        for (let taken; (taken = Atomics.load(sync, TAKEN)) < n;) Atomics.wait(sync, TAKEN, taken);
    };

    const ring = netMemory && new Ring(netMemory);
    const sound = soundMemory && new SoundRing(soundMemory);

    const imports = {
        ...wasi(memory, {
            args,
            env,
            // The time since `start`, which is before any thread's own.
            now: () => BigInt(Math.round((performance.timeOrigin - start + performance.now()) * 1e6)),
            realtime: () => BigInt(Date.now()) * 1_000_000n,
            random: (bytes) => crypto.getRandomValues(bytes),
            exit(status) {
                postMessage({ exit: status });
                sleepForever();
            },
            spawn(argument) {
                const id = Atomics.add(threads, 0, 1) + 1;
                postMessage({ start: { id, argument } });
                return id;
            },
            files,
        }),
        // What recomp-runtime's `host/web.rs` asks for.
        recomp: {
            draw: (task, only_other_images, game, bytes) =>
                tell(DRAW, task, 16, only_other_images !== 0, game, bytes),
            show: (vi, game, bytes) => tell(SHOW, vi, 14, false, game, bytes),
            input(at, count) {
                new Int32Array(memory.buffer, at, count).set(input.subarray(0, count));
            },
            net_send(to, at, count) {
                const bytes = new Uint8Array(memory.buffer, at, count).slice();
                net?.postMessage({ to, bytes }, [bytes.buffer]);
            },
            net_receive(at, room, from, ms) {
                if (!ring) return NOTHING;
                const got = ring.take(new Uint8Array(memory.buffer, at, room), ms);
                new Uint32Array(memory.buffer, from, 1)[0] = got.from;
                return got.length;
            },
            audio(at, frames, rate) {
                sound?.write(new Int16Array(memory.buffer, at, frames * 2), rate);
            },
            message(at, bytes) {
                const text = new Uint8Array(memory.buffer, at, bytes).slice();
                postMessage({ message: new TextDecoder().decode(text) });
            },
        },
    };
    const { exports } = new WebAssembly.Instance(module, imports);
    if (thread) {
        exports.wasi_thread_start(thread.id, thread.argument);
    } else {
        exports._start();
        postMessage({ exit: 0 });
    }
    postMessage({ ended: true });
};
