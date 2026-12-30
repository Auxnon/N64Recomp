// Runs a wasm32-wasip1-threads program in Node:
//
//   node rust/wasm/node.mjs <program.wasm> <arguments...>
//
// It has this process's environment and files; paths must be absolute. Each of its threads,
// its first too, is a worker. This thread only starts them, so that it can always answer.

import crypto from 'node:crypto';
import fs from 'node:fs';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { fileURLToPath } from 'node:url';

import { wasi } from './wasi.mjs';

const PAGE = 65536;
/** The most memory the program may use, as Rust links it by default. */
const MOST_PAGES = 2 ** 30 / PAGE;
const FIRST_PAGES = 2 ** 25 / PAGE;
/** The JavaScript engine's own stack for each thread; recompiled code nests deeply. */
const STACK_MB = 8;

// Descriptors are the process's, so the threads share them. Node can't move a descriptor's own
// position, so once a thread seeks, it keeps the position itself: programs that seek in one file
// from several threads aren't supported.
const positions = new Map();
const transfer = (move) => (fd, buffer) => {
    const at = positions.get(fd) ?? null;
    const done = move(fd, buffer, 0, buffer.length, at);
    if (at !== null) positions.set(fd, at + done);
    return done;
};
const files = {
    open(path, how) {
        const f = fs.constants;
        let flags = how.write ? (how.read ? f.O_RDWR : f.O_WRONLY) : f.O_RDONLY;
        if (how.create) flags |= f.O_CREAT;
        if (how.exclusive) flags |= f.O_EXCL;
        if (how.truncate) flags |= f.O_TRUNC;
        if (how.append) flags |= f.O_APPEND;
        return fs.openSync(path, flags, 0o644);
    },
    close(fd) {
        positions.delete(fd);
        fs.closeSync(fd);
    },
    read: transfer(fs.readSync),
    write: transfer(fs.writeSync),
    seek(fd, offset, whence) {
        const now = positions.get(fd);
        // Asking for the position of a file just opened.
        if (whence === 1 && offset === 0 && now === undefined) return 0;
        const from = [0, now ?? 0, fs.fstatSync(fd).size][whence];
        positions.set(fd, from + offset);
        return from + offset;
    },
    stat(file) {
        const stat = typeof file === 'number' ? fs.fstatSync(file) : fs.statSync(file);
        return { type: stat.isDirectory() ? 'directory' : 'file', size: stat.size };
    },
    mkdir: (path) => fs.mkdirSync(path),
    unlink: (path) => fs.unlinkSync(path),
};

if (isMainThread) {
    const [path, ...args] = process.argv.slice(2);
    if (!path) {
        console.error('usage: node node.mjs <program.wasm> <arguments...>');
        process.exit(1);
    }
    const shared = {
        module: new WebAssembly.Module(fs.readFileSync(path)),
        memory: new WebAssembly.Memory({ initial: FIRST_PAGES, maximum: MOST_PAGES, shared: true }),
        threads: new Int32Array(new SharedArrayBuffer(4)),
        args: [path, ...args],
    };
    const start = (thread) => {
        const worker = new Worker(fileURLToPath(import.meta.url), {
            workerData: { ...shared, thread },
            resourceLimits: { stackSizeMb: STACK_MB },
        });
        worker.on('message', (message) => {
            if (message.exit !== undefined) process.exit(message.exit);
            start(message.start);
        });
        worker.on('error', (e) => {
            console.error(`thread ${thread?.id ?? 0}:`, e.stack ?? e);
            process.exit(134);
        });
    };
    start(null);
} else {
    const { module, memory, threads, args, thread } = workerData;
    const imports = wasi(memory, {
        args,
        env: Object.entries(process.env).map(([name, value]) => `${name}=${value}`),
        now: () => process.hrtime.bigint(),
        realtime: () => BigInt(Date.now()) * 1_000_000n,
        random: (bytes) => crypto.randomFillSync(bytes),
        exit(status) {
            parentPort.postMessage({ exit: status });
            Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);
        },
        spawn(argument) {
            const id = Atomics.add(threads, 0, 1) + 1;
            parentPort.postMessage({ start: { id, argument } });
            return id;
        },
        files,
    });
    const { exports } = new WebAssembly.Instance(module, imports);
    if (thread) {
        exports.wasi_thread_start(thread.id, thread.argument);
    } else {
        exports._start();
        parentPort.postMessage({ exit: 0 });
    }
}
