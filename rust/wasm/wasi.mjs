// The part of WASI (preview 1, and wasi-threads) that Rust's standard library needs from the
// host of a wasm32-wasip1-threads program. What differs between hosts comes in as `system`:
//
//   args, env            arrays of strings (env as NAME=value)
//   now()                nanoseconds since some moment, the same for all threads (BigInt)
//   realtime()           nanoseconds since 1970 (BigInt)
//   random(bytes)        fills a Uint8Array
//   exit(status)         ends the whole program; doesn't return
//   spawn(argument)      starts a thread that calls `wasi_thread_start(id, argument)`, and
//                        returns its id
//   files                open/close/read/write/seek/stat/mkdir/unlink with descriptors that all
//                        threads share; they throw errors with a `code` such as ENOENT

const ERRNO = {
    EACCES: 2, EBADF: 8, EEXIST: 20, EINVAL: 28, EIO: 29, EISDIR: 31, ENOENT: 44, ENOSYS: 52,
    ENOTDIR: 54, EPERM: 63,
};
/** The directory all paths are in: the first descriptor after stdin, stdout and stderr. */
const ROOT = 3;
const TYPE = { device: 2, directory: 3, file: 4 };
const OPEN = { create: 1, directory: 2, exclusive: 4, truncate: 8 };
const ALL_RIGHTS = 0xFFFF_FFFFn;
const RIGHT_READ = 1n << 1n;
const RIGHT_WRITE = 1n << 6n;
const APPEND = 1;

export function wasi(memory, system) {
    // The memory may grow at any time, in any thread, so views are made when needed.
    const view = () => new DataView(memory.buffer);
    const bytes = (at, length) => new Uint8Array(memory.buffer, at >>> 0, length >>> 0);
    const text = (at, length) => new TextDecoder().decode(bytes(at, length).slice());
    const encoder = new TextEncoder();

    /** Lists of C strings, as arguments and the environment are given. */
    const strings = (list) => {
        const encoded = list.map((s) => encoder.encode(`${s}\0`));
        return {
            sizes(count, size) {
                view().setUint32(count, encoded.length, true);
                view().setUint32(size, encoded.reduce((sum, s) => sum + s.length, 0), true);
                return 0;
            },
            get(pointers, buffer) {
                for (const s of encoded) {
                    view().setUint32(pointers, buffer, true);
                    bytes(buffer, s.length).set(s);
                    pointers += 4;
                    buffer += s.length;
                }
                return 0;
            },
        };
    };
    const args = strings(system.args);
    const env = strings(system.env);

    /** Turns errors of `files` into WASI's numbers. */
    const guarded = (f) => (...values) => {
        try {
            return f(...values) ?? 0;
        } catch (e) {
            if (e?.code === undefined) throw e;
            return ERRNO[e.code] ?? ERRNO.EIO;
        }
    };
    const path = (at, length) => `/${text(at, length)}`;
    const writeStat = (at, { type, size }) => {
        bytes(at, 64).fill(0);
        view().setUint8(at + 16, TYPE[type]);
        view().setBigUint64(at + 24, 1n, true);
        view().setBigUint64(at + 32, BigInt(size), true);
    };
    /** Calls `f` with each buffer in a list, until one isn't used up. */
    const vectors = (at, count, f) => {
        let total = 0;
        for (let i = 0; i < count; i++) {
            const buffer = view().getUint32(at + 8 * i, true);
            const length = view().getUint32(at + 8 * i + 4, true);
            const done = f(buffer, length);
            total += done;
            if (done < length) break;
        }
        return total;
    };
    const sleeper = new Int32Array(new SharedArrayBuffer(4));

    const preview1 = {
        args_sizes_get: args.sizes,
        args_get: args.get,
        environ_sizes_get: env.sizes,
        environ_get: env.get,
        random_get(at, length) {
            const random = new Uint8Array(length);
            system.random(random);
            bytes(at, length).set(random);
            return 0;
        },
        clock_time_get(id, _precision, at) {
            view().setBigUint64(at, id === 0 ? system.realtime() : system.now(), true);
            return 0;
        },
        sched_yield: () => 0,
        proc_exit: (status) => system.exit(status),

        // Only used to sleep.
        poll_oneoff(subscriptions, events, count, happened) {
            if (count !== 1 || view().getUint8(subscriptions + 8) !== 0) return ERRNO.ENOSYS;
            const clock = view().getUint32(subscriptions + 16, true);
            let time = view().getBigUint64(subscriptions + 24, true);
            if (view().getUint16(subscriptions + 40, true) & 1) {
                time -= clock === 0 ? system.realtime() : system.now();
            }
            if (time > 0n) Atomics.wait(sleeper, 0, 0, Number(time) / 1e6);
            bytes(events, 32).fill(0);
            view().setBigUint64(events, view().getBigUint64(subscriptions, true), true);
            view().setUint32(happened, 1, true);
            return 0;
        },

        fd_prestat_get(fd, at) {
            if (fd !== ROOT) return ERRNO.EBADF;
            view().setUint32(at, 0, true);
            view().setUint32(at + 4, 1, true);
            return 0;
        },
        fd_prestat_dir_name(fd, at, _length) {
            if (fd !== ROOT) return ERRNO.EBADF;
            view().setUint8(at, '/'.charCodeAt(0));
            return 0;
        },
        fd_fdstat_get: guarded((fd, at) => {
            const known = fd < ROOT ? 'device' : fd === ROOT ? 'directory' : null;
            const type = known ?? system.files.stat(fd).type;
            bytes(at, 24).fill(0);
            view().setUint8(at, TYPE[type]);
            view().setBigUint64(at + 8, ALL_RIGHTS, true);
            view().setBigUint64(at + 16, ALL_RIGHTS, true);
        }),
        fd_filestat_get: guarded((fd, at) => writeStat(at, system.files.stat(fd))),
        fd_close: guarded((fd) => system.files.close(fd)),
        fd_read: guarded((fd, at, count, read) => {
            const total = vectors(at, count, (buffer, length) => {
                const part = new Uint8Array(length);
                const done = system.files.read(fd, part);
                bytes(buffer, done).set(part.subarray(0, done));
                return done;
            });
            view().setUint32(read, total, true);
        }),
        fd_write: guarded((fd, at, count, written) => {
            const total = vectors(at, count, (buffer, length) =>
                system.files.write(fd, bytes(buffer, length).slice()));
            view().setUint32(written, total, true);
        }),
        fd_seek: guarded((fd, offset, whence, at) => {
            view().setBigUint64(at, BigInt(system.files.seek(fd, Number(offset), whence)), true);
        }),
        path_open: guarded((_dir, _follow, at, length, how, rights, _inherited, flags, opened) => {
            const fd = system.files.open(path(at, length), {
                read: (rights & RIGHT_READ) !== 0n,
                write: (rights & RIGHT_WRITE) !== 0n,
                append: (flags & APPEND) !== 0,
                create: (how & OPEN.create) !== 0,
                exclusive: (how & OPEN.exclusive) !== 0,
                truncate: (how & OPEN.truncate) !== 0,
            });
            view().setUint32(opened, fd, true);
        }),
        path_filestat_get: guarded((_dir, _flags, at, length, stat) =>
            writeStat(stat, system.files.stat(path(at, length)))),
        path_create_directory: guarded((_dir, at, length) =>
            system.files.mkdir(path(at, length))),
        path_unlink_file: guarded((_dir, at, length) => system.files.unlink(path(at, length))),
    };
    return {
        env: { memory },
        wasi_snapshot_preview1: preview1,
        wasi: { 'thread-spawn': system.spawn },
    };
}
