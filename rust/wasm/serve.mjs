// Serves a folder made by build.sh, for trying it out:
//
//   node rust/wasm/serve.mjs <folder> [<port> [<address>]]
//
// It sends the headers that let the page share memory between threads. Browsers also ask for
// HTTPS for that, except from this machine (localhost). Players of the game it serves can also
// play together, through it (relay.mjs).

import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

import { relay } from './relay.mjs';

const [folder, port = '8064', address = '127.0.0.1'] = process.argv.slice(2);
if (!folder) {
    console.error('usage: node serve.mjs <folder> [<port> [<address>]]');
    process.exit(1);
}
const TYPES = {
    '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript',
    '.json': 'application/json', '.wasm': 'application/wasm',
};
const root = fs.realpathSync(folder);
const server = http.createServer((request, response) => {
    const headers = {
        'Cross-Origin-Opener-Policy': 'same-origin',
        'Cross-Origin-Embedder-Policy': 'require-corp',
        'Cache-Control': 'no-cache',
    };
    const fail = (status) => response.writeHead(status, headers).end();
    let file;
    try {
        const { pathname } = new URL(request.url, 'http://localhost');
        const name = pathname.endsWith('/') ? `${pathname}index.html` : pathname;
        file = path.join(root, path.normalize(decodeURIComponent(name)));
        if (!file.startsWith(root + path.sep) || !fs.statSync(file).isFile()) return fail(404);
    } catch {
        return fail(404);
    }
    response.writeHead(200, {
        ...headers,
        'Content-Type': TYPES[path.extname(file)] ?? 'application/octet-stream',
        'Content-Length': fs.statSync(file).size,
    });
    fs.createReadStream(file).pipe(response);
});
relay(server);
server.listen(Number(port), address, () => {
    console.log(`http://${address === '127.0.0.1' ? 'localhost' : address}:${server.address().port}/`);
});
