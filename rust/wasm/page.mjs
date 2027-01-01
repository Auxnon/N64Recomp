// Runs a recompiled game in a browser page.
//
// The page must be cross-origin isolated (serve.mjs sends the headers for it): the game's threads
// are workers that share its memory.

import { direct } from './direct.mjs';
import { Files } from './files.mjs';
import { Ring } from './net-ring.mjs';
import { INPUT_WORDS, watchInput } from './input.mjs';
import { play } from './sound.mjs';

const PAGE = 65536;
/** The most memory the program may use, as Rust links it by default. */
const MOST_PAGES = 2 ** 30 / PAGE;
const FIRST_PAGES = 2 ** 25 / PAGE;
/** What the renderer copies of the game's memory: all that an N64 has. */
const GAME_MEMORY = 8 * 2 ** 20;
/** For files the game writes. */
const FILE_SPACE = 64 * 2 ** 20;

/**
 * An address for a module here that needs no network, and nor do the modules it imports. A game
 * can start a thread at any time, and a server far away would be slow, or gone.
 */
async function kept(name) {
    const response = await fetch(new URL(name, import.meta.url));
    if (!response.ok) throw new Error(`${name} can't be loaded (${response.status}).`);
    let source = await response.text();
    for (const [whole, imported] of source.matchAll(/ from '(\.\/[^']+)'/g)) {
        source = source.replace(whole, ` from '${await kept(imported)}'`);
    }
    return URL.createObjectURL(new Blob([source], { type: 'text/javascript' }));
}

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
 * Connects to others: `game` is {host: true} for a new game, or {join: <its code>}. `server` is
 * where relay.mjs is, if not next to this page, and `lost` is called if it goes away. `ice`, if
 * given, is what direct.mjs uses instead of what the server says, and `news` gets its lines for
 * the player. Returns what `start` needs, with the game's code as `code`. Throws an error for the
 * player to read.
 */
export async function connect(game, options = {}) {
    const { server = new URL('net', document.baseURI), lost, ice, news } = options;
    const url = new URL(server);
    url.protocol = url.protocol.replace('http', 'ws');
    url.search = game.host ? '?host' : `?join=${encodeURIComponent(game.join)}`;
    const memory = Ring.memory();
    const worker = new Worker(new URL('./net.mjs', import.meta.url), { type: 'module' });
    worker.postMessage({ url: url.href, memory });
    const answer = await new Promise((reply) => {
        worker.onmessage = ({ data }) => reply(data);
        worker.onerror = (e) => reply({ error: e.message });
    });
    const { code, error } = answer;
    if (error) {
        worker.terminate();
        throw new Error(error);
    }
    direct(worker, { host: Boolean(game.host), ice: ice === undefined ? answer.ice : ice, news });
    worker.onmessage = ({ data }) => {
        if (data.lost) lost?.();
    };
    const env = game.host ? { RECOMP_NET_HOST: '1' } : { RECOMP_NET_JOIN: code };
    return { code, worker, memory, env };
}

/**
 * Starts a game. `options`:
 *
 *   program     the game, a compiled WebAssembly.Module
 *   canvas      what it draws on
 *   files       {path: Uint8Array} to begin with
 *   args, env   {name: value} for `env`
 *   net         what `connect` returned, to play with others
 *   sound       what sound.mjs's `sound` returned, to hear it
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

    const workers = new Set(options.net ? [options.net.worker] : []);
    let ended = false;
    const input = new Int32Array(new SharedArrayBuffer(INPUT_WORDS * 4));
    const stopInput = watchInput(input, print, options.touch);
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
    const add = (name, url = new URL(name, import.meta.url)) => {
        const worker = new Worker(url, { type: 'module' });
        workers.add(worker);
        worker.onerror = (e) => broken(`${name}: ${e.message} (${e.filename}:${e.lineno})`);
        return worker;
    };

    const memory = new WebAssembly.Memory({
        initial: FIRST_PAGES, maximum: MOST_PAGES, shared: true,
    });
    const sync = new Int32Array(new SharedArrayBuffer(8));
    const thread = await kept('./thread.mjs');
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

    if (options.sound) play(options.sound);
    const shared = {
        module: options.program,
        memory,
        sync,
        input,
        fileMemory,
        threads: new Int32Array(new SharedArrayBuffer(4)),
        netMemory: options.net?.memory,
        soundMemory: options.sound?.memory,
        args: ['game', ...options.args ?? []],
        env: Object.entries({ ...options.env, ...options.net?.env }).map(([name, value]) => `${name}=${value}`),
        start: performance.timeOrigin,
    };
    const startThread = (start) => {
        if (ended) return;
        const worker = add('./thread.mjs', thread);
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
        const channel = options.net && new MessageChannel();
        if (channel) options.net.worker.postMessage({ port: channel.port1 }, [channel.port1]);
        const ports = [port2, ...channel ? [channel.port2] : []];
        worker.postMessage({ ...shared, thread: start, renderer: port2, net: channel?.port2 }, ports);
    };
    startThread(null);

    return {
        files,
        resize: (width, height) => renderer.postMessage({ size: [width, height] }),
    };
}
