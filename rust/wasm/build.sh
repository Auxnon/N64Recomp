#!/bin/bash
# Puts together a folder that plays a recompiled game in a browser (serve it with serve.mjs):
#
#   rust/wasm/build.sh <game.wasm> <title> <folder>
#
# The game is built for wasm32-wasip1-threads with recomp-runtime's feature `web`. $KEYS is what
# the page says about the keyboard. $TOUCH is which buttons a touch screen gets, as
# "<number>=<label> ..." with the numbers of the web's standard gamepad (see touch.mjs); without it,
# there are none. Needs wasm-pack, and `rustup target add wasm32-unknown-unknown`. The folder
# holds the game's code: it isn't ours to give away.
set -eu
[ $# -ge 3 ] || { sed -n '2,10s/^# \{0,1\}//p' "$0"; exit 1; }
game=$(realpath "$1") title=$2 folder=$(realpath -m "$3"); shift 3
here=$(cd "$(dirname "$0")" && pwd)

mkdir -p "$folder"
# Browsers that have WebGPU have SIMD too.
export RUSTFLAGS="-C target-feature=+simd128" CARGO_PROFILE_RELEASE_LTO=fat
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
# Whatever else is given goes to cargo.
wasm-pack build "$here/../recomp-web" --release --target web --no-typescript --no-pack \
    --out-dir "$folder/renderer" -- "$@"
cp "$here"/index.html "$here"/{page,thread,renderer,renderer-messages,files,input,net,net-ring,direct,sound,sound-ring,sound-worklet,touch,wasi}.mjs "$folder"
cp "$game" "$folder/game.wasm"
node -e '
    const [title, keys, touch] = process.argv.slice(1);
    const buttons = touch.split(/\s+/).filter(Boolean).map((pair) => {
        const [, number, label] = pair.match(/^(\d+)=(.+)$/) ?? [];
        if (!label) throw new Error(`TOUCH: ${pair} is not <number>=<label>`);
        return [Number(number), label];
    });
    console.log(JSON.stringify({ title, keys, touch: buttons }));
' "$title" "${KEYS:-}" "${TOUCH:-}" > "$folder/game.json"
# Smaller to send (site.mjs does if there is one).
node -e '
    const [fs, zlib] = [require("fs"), require("zlib")], { constants } = zlib;
    for (const file of process.argv.slice(1)) {
        const params = { [constants.BROTLI_PARAM_QUALITY]: 9, [constants.BROTLI_PARAM_LGWIN]: 24 };
        fs.writeFileSync(`${file}.br`, zlib.brotliCompressSync(fs.readFileSync(file), { params }));
    }' "$folder/game.wasm" "$folder"/renderer/recomp_web{_bg.wasm,.js}
