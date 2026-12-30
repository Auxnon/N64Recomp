// A small file system in shared memory, so that all of a program's threads see the same files:
// what `system.files` in wasi.mjs is in a browser. It only lasts as long as the page.

const FILES = 128;
const DESCRIPTORS = 64;
const FIRST_DESCRIPTOR = 4; // After stdin, stdout, stderr and the root directory.

// Everything is in one Int32Array: the lock and where free space starts, the files, the
// descriptors; then the contents. A deleted file's space goes to the next one in its place.
const LOCK = 0;
const FREE = 1;
const HEADER = 2;
/** Of a file: what it is, its contents' start and size, the space it has, its path. */
const [KIND, START, SIZE, SPACE, PATH_LENGTH, PATH] = [0, 1, 2, 3, 4, 5];
const PATH_BYTES = 236;
const FILE_WORDS = PATH + PATH_BYTES / 4;
/** Of a descriptor: its file's number + 1, or 0 if it's free. */
const [FILE, POSITION, APPEND] = [0, 1, 2];
const DESCRIPTOR_WORDS = 3;
const TABLE_WORDS = HEADER + FILES * FILE_WORDS + DESCRIPTORS * DESCRIPTOR_WORDS;

const [NONE, PLAIN, DIRECTORY, DELETED] = [0, 1, 2, 3];

const error = (code, path) => Object.assign(new Error(`${code}: ${path}`), { code });
const clean = (path) => `/${path.split('/').filter((part) => part && part !== '.').join('/')}`;

export class Files {
    /** Shared memory for the files of a program; `bytes` for their contents. */
    static memory(bytes) {
        return new SharedArrayBuffer((TABLE_WORDS + Math.ceil(bytes / 4)) * 4);
    }

    /** `echo(fd, bytes)` gets what is written to stdout (1) and stderr (2). */
    constructor(memory, echo = () => {}) {
        this.words = new Int32Array(memory);
        this.bytes = new Uint8Array(memory);
        this.echo = echo;
        Atomics.compareExchange(this.words, FREE, 0, TABLE_WORDS * 4);
        for (const name of ['open', 'close', 'read', 'write', 'seek', 'stat', 'mkdir', 'unlink',
            'put', 'get', 'list']) {
            const f = this[name].bind(this);
            this[name] = (...values) => {
                this.lock();
                try {
                    return f(...values);
                } finally {
                    this.unlock();
                }
            };
        }
    }

    // The page's own thread may not wait, so it tries again and again. Nobody holds it for long.
    lock() {
        while (Atomics.compareExchange(this.words, LOCK, 0, 1) !== 0) {
            if (globalThis.document === undefined) Atomics.wait(this.words, LOCK, 1, 1);
        }
    }

    unlock() {
        Atomics.store(this.words, LOCK, 0);
        Atomics.notify(this.words, LOCK, 1);
    }

    path(file) {
        const at = (file + PATH) * 4;
        return new TextDecoder().decode(this.bytes.slice(at, at + this.words[file + PATH_LENGTH]));
    }

    /** Where in `words` the file with this path is, or null. */
    find(path) {
        for (let i = 0; i < FILES; i++) {
            const file = HEADER + i * FILE_WORDS;
            const kind = this.words[file + KIND];
            if ((kind === PLAIN || kind === DIRECTORY) && this.path(file) === path) return file;
        }
        return null;
    }

    add(path, kind) {
        const parent = path.slice(0, path.lastIndexOf('/'));
        if (parent !== '') {
            const file = this.find(parent);
            if (file === null) throw error('ENOENT', parent);
            if (this.words[file + KIND] !== DIRECTORY) throw error('ENOTDIR', parent);
        }
        const name = new TextEncoder().encode(path);
        if (name.length > PATH_BYTES) throw error('EINVAL', path);
        for (let i = 0; i < FILES; i++) {
            const file = HEADER + i * FILE_WORDS;
            if (this.words[file + KIND] !== NONE) continue;
            this.words[file + KIND] = kind;
            this.words[file + SIZE] = 0;
            this.words[file + PATH_LENGTH] = name.length;
            this.bytes.set(name, (file + PATH) * 4);
            return file;
        }
        throw error('EIO', path);
    }

    /** Has `file` hold `size` bytes. */
    grow(file, size) {
        const { words, bytes } = this;
        if (size > words[file + SPACE]) {
            const space = Math.ceil(Math.max(size, 2 * words[file + SPACE], 4096) / 8) * 8;
            const start = words[FREE];
            if (start + space > bytes.length) throw error('EIO', 'no space left');
            words[FREE] = start + space;
            bytes.copyWithin(start, words[file + START], words[file + START] + words[file + SIZE]);
            words[file + START] = start;
            words[file + SPACE] = space;
        }
        const end = words[file + START] + words[file + SIZE];
        if (size > words[file + SIZE]) bytes.fill(0, end, words[file + START] + size);
        words[file + SIZE] = size;
    }

    descriptor(fd) {
        const i = fd - FIRST_DESCRIPTOR;
        const at = HEADER + FILES * FILE_WORDS + i * DESCRIPTOR_WORDS;
        if (i < 0 || i >= DESCRIPTORS || this.words[at + FILE] === 0) throw error('EBADF', fd);
        return { at, file: this.words[at + FILE] - 1 };
    }

    open(name, how) {
        const path = clean(name);
        let file = this.find(path);
        if (file !== null && how.exclusive) throw error('EEXIST', path);
        if (file !== null && this.words[file + KIND] === DIRECTORY) throw error('EISDIR', path);
        if (file === null && !how.create) throw error('ENOENT', path);
        file ??= this.add(path, PLAIN);
        if (how.truncate) this.words[file + SIZE] = 0;
        for (let i = 0; i < DESCRIPTORS; i++) {
            const at = HEADER + FILES * FILE_WORDS + i * DESCRIPTOR_WORDS;
            if (this.words[at + FILE] !== 0) continue;
            this.words[at + FILE] = file + 1;
            this.words[at + POSITION] = 0;
            this.words[at + APPEND] = how.append ? 1 : 0;
            return i + FIRST_DESCRIPTOR;
        }
        throw error('EIO', path);
    }

    close(fd) {
        const { at, file } = this.descriptor(fd);
        this.words[at + FILE] = 0;
        if (this.words[file + KIND] === DELETED && !this.isOpen(file)) this.words[file + KIND] = NONE;
    }

    isOpen(file) {
        const table = HEADER + FILES * FILE_WORDS;
        return Array.from({ length: DESCRIPTORS }, (_, i) => table + i * DESCRIPTOR_WORDS)
            .some((at) => this.words[at + FILE] === file + 1);
    }

    read(fd, buffer) {
        if (fd === 0) return 0;
        const { at, file } = this.descriptor(fd);
        const position = this.words[at + POSITION];
        const length = Math.max(0, Math.min(buffer.length, this.words[file + SIZE] - position));
        const start = this.words[file + START] + position;
        buffer.set(this.bytes.subarray(start, start + length));
        this.words[at + POSITION] = position + length;
        return length;
    }

    write(fd, buffer) {
        if (fd === 1 || fd === 2) {
            this.echo(fd, buffer);
            return buffer.length;
        }
        const { at, file } = this.descriptor(fd);
        const from = this.words[at + APPEND] ? this.words[file + SIZE] : this.words[at + POSITION];
        const end = from + buffer.length;
        if (end > this.words[file + SIZE]) this.grow(file, end);
        this.bytes.set(buffer, this.words[file + START] + from);
        this.words[at + POSITION] = end;
        return buffer.length;
    }

    seek(fd, offset, whence) {
        const { at, file } = this.descriptor(fd);
        const from = [0, this.words[at + POSITION], this.words[file + SIZE]][whence];
        if (from === undefined || from + offset < 0) throw error('EINVAL', fd);
        this.words[at + POSITION] = from + offset;
        return from + offset;
    }

    stat(what) {
        if (typeof what !== 'number' && clean(what) === '/') return { type: 'directory', size: 0 };
        const file = typeof what === 'number' ? this.descriptor(what).file : this.find(clean(what));
        if (file === null) throw error('ENOENT', what);
        const directory = this.words[file + KIND] === DIRECTORY;
        return { type: directory ? 'directory' : 'file', size: this.words[file + SIZE] };
    }

    mkdir(name) {
        const path = clean(name);
        if (path === '/' || this.find(path) !== null) throw error('EEXIST', path);
        this.add(path, DIRECTORY);
    }

    unlink(name) {
        const file = this.find(clean(name));
        if (file === null) throw error('ENOENT', name);
        if (this.words[file + KIND] === DIRECTORY) throw error('EISDIR', name);
        // It goes on for descriptors that have it open.
        this.words[file + KIND] = this.isOpen(file) ? DELETED : NONE;
    }

    // For the page.

    /** Makes a file with these contents, and the directories it is in. */
    put(name, contents) {
        const path = clean(name);
        for (let end = path.indexOf('/', 1); end > 0; end = path.indexOf('/', end + 1)) {
            if (this.find(path.slice(0, end)) === null) this.add(path.slice(0, end), DIRECTORY);
        }
        const file = this.find(path) ?? this.add(path, PLAIN);
        this.words[file + SIZE] = 0;
        this.grow(file, contents.length);
        this.bytes.set(contents, this.words[file + START]);
    }

    /** A copy of a file's contents, or null. */
    get(name) {
        const file = this.find(clean(name));
        if (file === null || this.words[file + KIND] !== PLAIN) return null;
        const start = this.words[file + START];
        return this.bytes.slice(start, start + this.words[file + SIZE]);
    }

    /** The paths of all files. */
    list() {
        return Array.from({ length: FILES }, (_, i) => HEADER + i * FILE_WORDS)
            .filter((file) => this.words[file + KIND] === PLAIN)
            .map((file) => this.path(file));
    }
}
