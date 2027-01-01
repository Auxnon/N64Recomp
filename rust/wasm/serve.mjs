// Serves a folder made by build.sh, and lets those who open it play together (site.mjs):
//
//   [ACCESS_CODE=<code>] [ICE_SERVERS=<servers>] \
//       node rust/wasm/serve.mjs <folder> [<port> [<address>]]
//
// Without an access code only this machine's own names work (localhost). ICE_SERVERS is where
// browsers learn their addresses, to connect directly (direct.mjs): STUN addresses separated by
// spaces, or RTCIceServers in JSON; empty for none (as on one network), `off` not to connect
// directly at all. Without it, Cloudflare's STUN server (relay.mjs's `ICE`).

import { site } from './site.mjs';

const [folder, port = '8064', address = '127.0.0.1'] = process.argv.slice(2);
if (!folder) {
    console.error('usage: node serve.mjs <folder> [<port> [<address>]]');
    process.exit(1);
}
const given = process.env.ICE_SERVERS?.trim();
const ice = given === undefined ? undefined : given === 'off' ? null
    : given.startsWith('[') ? JSON.parse(given)
        : given.split(/\s+/).filter(Boolean).map((urls) => ({ urls }));
const server = site(folder, { code: (process.env.ACCESS_CODE ?? '').trim(), ice });
server.listen(Number(port), address, () => {
    console.log(`http://${address === '127.0.0.1' ? 'localhost' : address}:${server.address().port}/`);
});
// As process 1 of a container it wouldn't stop otherwise.
for (const signal of ['SIGTERM', 'SIGINT']) process.on(signal, () => process.exit(0));
