// The server for a folder made by build.sh: its files, and playing together (relay.mjs).
//
// It sends the headers that let the page share memory between threads. Browsers want HTTPS for
// that too, except from this machine (localhost): something in front has to do it.
//
// The folder holds the game's code, which isn't ours to give away. So under any name but this
// machine's it takes an access code, and without one set it refuses everybody.

import { createHash, timingSafeEqual } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

import { relay } from './relay.mjs';

const TYPES = {
    '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.mjs': 'text/javascript',
    '.json': 'application/json', '.wasm': 'application/wasm',
};
const HEADERS = {
    'Cross-Origin-Opener-Policy': 'same-origin',
    'Cross-Origin-Embedder-Policy': 'require-corp',
    // For this player's browser only, which asks each time whether it has the newest.
    'Cache-Control': 'private, no-cache',
    'Referrer-Policy': 'no-referrer',
    'X-Content-Type-Options': 'nosniff',
    'X-Frame-Options': 'DENY',
    'X-Robots-Tag': 'noindex',
};
const COOKIE = 'access';
const YEAR = 365 * 24 * 60 * 60;
/** How long a wrong code takes, in ms. */
const WRONG = 1000;

const digest = (text) => createHash('sha256').update(`recompiled game: ${text}`).digest('hex');
const same = (a, b) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));

const askForCode = (problem) => `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>Access code</title>
<style>
    :root { color-scheme: dark; }
    body { max-width: 36rem; margin: 15vh auto; padding: 0 1rem; background: #111; color: #ddd;
        font: 16px/1.5 system-ui, sans-serif; }
</style>
<script>
    // A code isn't to be typed into a page that anybody on the way can read.
    if (!isSecureContext) location.protocol = 'https:';
</script>
<form method="post">
    <p><label>Access code: <input type="password" name="code" required autofocus></label>
        <button>Go on</button></p>
    <p role="alert">${problem}</p>
</form>
</html>
`;

/**
 * A node:http server for `folder`; `code` is the access code, if there is one. `ice` is for
 * relay.mjs: what browsers use to connect directly.
 */
export function site(folder, { code = '', wrong = WRONG, ice } = {}) {
    const root = fs.realpathSync(folder);
    const token = code && digest(code);

    /** Null if this request may have anything, or why not. */
    const refusal = (request) => {
        if (!code) {
            const name = (request.headers.host ?? '').replace(/:\d+$/, '');
            const here = ['localhost', '127.0.0.1', '[::1]'].includes(name);
            return here ? null : 'This server has no access code set, so it is closed.';
        }
        const cookies = (request.headers.cookie ?? '').split(';').map((one) => one.trim());
        return cookies.some((one) => same(one, `${COOKIE}=${token}`)) ? null : '';
    };

    const answer = (response, status, headers, body) =>
        response.writeHead(status, { ...HEADERS, ...headers }).end(body);
    const ask = (response, status, problem) =>
        answer(response, status, { 'Content-Type': TYPES['.html'] }, askForCode(problem));

    const takeCode = async (request, response) => {
        let form = '';
        for await (const part of request) {
            form += part;
            if (form.length > 1000) return request.destroy();
        }
        const given = new URLSearchParams(form).get('code') ?? '';
        if (!code || !same(digest(given), token)) {
            await new Promise((later) => setTimeout(later, wrong));
            return ask(response, 401, 'That isn\'t the code.');
        }
        const plain = /^(localhost|127\.0\.0\.1|\[::1\])(:|$)/.test(request.headers.host ?? '');
        answer(response, 303, {
            'Set-Cookie': `${COOKIE}=${token}; Path=/; Max-Age=${YEAR}; HttpOnly; SameSite=Lax`
                + (plain ? '' : '; Secure'),
            // Back to the same page, with the game to join.
            Location: request.url.replace(/^\/+/, '/'),
        });
    };

    const send = (request, response) => {
        let file, stat;
        try {
            const { pathname } = new URL(request.url, 'http://localhost');
            const name = pathname.endsWith('/') ? `${pathname}index.html` : pathname;
            file = path.join(root, path.normalize(decodeURIComponent(name)));
            stat = file.startsWith(root + path.sep) && fs.statSync(file);
            if (!stat || !stat.isFile()) return answer(response, 404);
        } catch {
            return answer(response, 404);
        }
        const headers = {
            'Content-Type': TYPES[path.extname(file)] ?? 'application/octet-stream',
            Vary: 'Accept-Encoding',
        };
        // build.sh compresses the large ones.
        if (/\bbr\b/.test(request.headers['accept-encoding'] ?? '') && fs.existsSync(`${file}.br`)) {
            file += '.br';
            stat = fs.statSync(file);
            headers['Content-Encoding'] = 'br';
        }
        headers.ETag = `W/"${stat.size.toString(36)}-${Math.round(stat.mtimeMs).toString(36)}"`;
        const known = (request.headers['if-none-match'] ?? '').split(',').map((one) => one.trim());
        if (known.includes(headers.ETag)) return answer(response, 304, headers);
        headers['Content-Length'] = stat.size;
        if (request.method === 'HEAD') return answer(response, 200, headers);
        response.writeHead(200, { ...HEADERS, ...headers });
        fs.createReadStream(file).on('error', () => response.destroy()).pipe(response);
    };

    const server = http.createServer((request, response) => {
        const problem = refusal(request);
        // Proxies such as Cloudflare say how the player came.
        if (request.headers['x-forwarded-proto'] === 'http') {
            const url = `https://${request.headers.host}${request.url}`;
            answer(response, 308, { Location: url });
        } else if (request.method === 'POST' && problem === '') {
            takeCode(request, response).catch(() => response.destroy());
        } else if (!['GET', 'HEAD'].includes(request.method)) {
            answer(response, 405, { Allow: 'GET, HEAD' });
        } else if (problem) {
            answer(response, 403, { 'Content-Type': 'text/plain' }, `${problem}\n`);
        } else if (problem === '') {
            ask(response, 401, '');
        } else {
            send(request, response);
        }
    });
    relay(server, { allowed: (request) => refusal(request) === null, ice });
    return server;
}
