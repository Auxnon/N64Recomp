// The keyboard and gamepads, for the game's threads: the page writes what is pressed into shared
// memory. The numbers are as recomp-shell's `web.rs` reads them.

const PADS = 8;
const PAD_WORDS = 6;
const KEY_WORDS = 1 + 8;
export const INPUT_WORDS = KEY_WORDS + PADS * PAD_WORDS;

const AXIS = 32767;
/** How often gamepads are looked at, in milliseconds. A browser only tells when asked. */
const EVERY = 4;

/** USB's numbers for keys, by where they are on the keyboard. */
const KEYS = new Map([
    ...Array.from('ABCDEFGHIJKLMNOPQRSTUVWXYZ', (letter, n) => [`Key${letter}`, 4 + n]),
    ['Enter', 40], ['Escape', 41], ['Backspace', 42], ['Tab', 43], ['Space', 44],
    ['ArrowRight', 79], ['ArrowLeft', 80], ['ArrowDown', 81], ['ArrowUp', 82],
]);

/**
 * Keeps `words` (a shared Int32Array of INPUT_WORDS) current, and `print`s which gamepads it
 * can't use. `touch` (touch.mjs's TouchPad), if there is one, is the last gamepad when the
 * browser has none there. Returns a function that stops it.
 */
export function watchInput(words, print, touch) {
    const stop = new AbortController();
    const on = (name, f) => addEventListener(name, f, { signal: stop.signal });

    const releaseKeys = () => words.fill(0, 1, KEY_WORDS);
    on('keydown', (e) => {
        const key = KEYS.get(e.code);
        // The browser's own shortcuts stay.
        if (key === undefined || e.ctrlKey || e.altKey || e.metaKey) return;
        e.preventDefault();
        words[1 + (key >> 5)] |= 1 << (key & 31);
    });
    on('keyup', (e) => {
        const key = KEYS.get(e.code);
        if (key !== undefined) words[1 + (key >> 5)] &= ~(1 << (key & 31));
    });
    // Their releases go elsewhere.
    on('blur', releaseKeys);

    // What is touched goes in at once, as keys do. False if a gamepad has its place.
    const touched = () => {
        const at = KEY_WORDS + (PADS - 1) * PAD_WORDS;
        if (navigator.getGamepads?.()[PADS - 1]?.connected) return false;
        if (touch.connected) {
            const axes = [touch.x, touch.y, 0, 0].map((axis) => Math.round(axis * AXIS));
            words.set([1, touch.buttons, ...axes], at);
        } else {
            words.fill(0, at, at + PAD_WORDS);
        }
        return true;
    };
    if (touch) touch.changed = touched;

    const unknown = new Set();
    const look = () => {
        words[0] = document.hasFocus() ? 1 : 0;
        // It is only there on pages that a browser trusts.
        const pads = navigator.getGamepads?.() ?? [];
        for (let n = 0; n < PADS; n++) {
            const at = KEY_WORDS + n * PAD_WORDS;
            const pad = pads[n];
            if (n === PADS - 1 && !pad?.connected && touch?.connected && touched()) continue;
            if (pad?.connected && pad.mapping === 'standard') {
                words[at + 1] = pad.buttons.slice(0, 16)
                    .reduce((all, button, bit) => all | (button.pressed ? 1 << bit : 0), 0);
                for (let axis = 0; axis < 4; axis++) {
                    words[at + 2 + axis] = Math.round((pad.axes[axis] ?? 0) * AXIS);
                }
                words[at] = 1;
                continue;
            }
            words.fill(0, at, at + PAD_WORDS);
            if (pad?.connected && !unknown.has(pad.id)) {
                unknown.add(pad.id);
                print(`[input] this browser doesn't know the buttons of ${pad.id}`);
            }
        }
    };
    look();
    const timer = setInterval(look, EVERY);

    return () => {
        clearInterval(timer);
        stop.abort();
        if (touch) touch.changed = () => {};
        words.fill(0);
    };
}
