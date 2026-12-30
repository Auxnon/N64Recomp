// Serves a folder made by build.sh, and lets those who open it play together (site.mjs):
//
//   [ACCESS_CODE=<code>] node rust/wasm/serve.mjs <folder> [<port> [<address>]]
//
// Without an access code only this machine's own names work (localhost).

import { site } from './site.mjs';

const [folder, port = '8064', address = '127.0.0.1'] = process.argv.slice(2);
if (!folder) {
    console.error('usage: node serve.mjs <folder> [<port> [<address>]]');
    process.exit(1);
}
const server = site(folder, { code: (process.env.ACCESS_CODE ?? '').trim() });
server.listen(Number(port), address, () => {
    console.log(`http://${address === '127.0.0.1' ? 'localhost' : address}:${server.address().port}/`);
});
// As process 1 of a container it wouldn't stop otherwise.
for (const signal of ['SIGTERM', 'SIGINT']) process.on(signal, () => process.exit(0));
