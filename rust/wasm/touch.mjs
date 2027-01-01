// Buttons on the screen for phones and tablets, which the game sees as one more gamepad. They
// only show once the screen is touched (a mouse doesn't count), and can be made small.
//
// Which buttons there are is the game's (`game.json`'s `touch`: [number, label] pairs, numbers as
// in the web's "standard gamepad"). Where one goes follows from its number: 0 to 3 in a diamond on
// the right (0 at the bottom, 1 right, 2 left, 3 top), 4 and 6 at the top left, 5 and 7 at the top
// right, 8 and 9 in the middle by the button that makes them small. There is always a stick on the
// left. The d-pad (12 to 15) isn't drawn.

/**
 * The gamepad's state, as `input.mjs` reads it: web axes have down positive. `changed` is called
 * each time it changes: browsers hold timers back for a while after a touch, in case it scrolls,
 * so what is pressed can't wait to be looked at.
 */
export class TouchPad {
    connected = false;
    buttons = 0;
    x = 0;
    y = 0;
    changed = () => {};
}

/** How far from its middle the stick is all the way over, as a part of its ring's radius. */
const FULL = 0.75;
/** The shortest press, in milliseconds: a tap still lasts a few of the game's frames. */
const SHORTEST = 50;

const STYLE = `
.touch { display: none; position: fixed; inset: 0; pointer-events: none; z-index: 2;
    user-select: none; -webkit-user-select: none; -webkit-touch-callout: none;
    --s: clamp(44px, min(19vh, 13vw), 112px); --m: calc(var(--s) * 0.3);
    --left: calc(env(safe-area-inset-left, 0px) + var(--m));
    --right: calc(env(safe-area-inset-right, 0px) + var(--m));
    --bottom: calc(env(safe-area-inset-bottom, 0px) + var(--m));
    --top: calc(env(safe-area-inset-top, 0px) + var(--m)); }
body.playing.touching .touch { display: block; }
body.playing.touching { touch-action: none; }
.touch > * { position: absolute; pointer-events: auto; touch-action: none; }
.touch [data-button], .touch .hide { display: flex; align-items: center; justify-content: center;
    box-sizing: border-box; border: 2px solid #fff8; background: #0005; color: #fffd;
    text-shadow: 0 0 3px #000;
    font: 600 calc(var(--s) * 0.32)/1 system-ui, sans-serif; }
.touch [data-button].down { background: #fff6; border-color: #fffd; }
.touch .stick { left: var(--left); bottom: var(--bottom); width: calc(var(--s) * 2.6);
    height: calc(var(--s) * 2.6); }
.touch .ring { position: absolute; inset: calc(var(--s) * 0.3); border-radius: 50%;
    border: 2px solid #fff8; background: #0003; }
.touch .knob { position: absolute; left: 50%; top: 50%; width: var(--s); height: var(--s);
    margin: calc(var(--s) * -0.5); border-radius: 50%; background: #fff5; border: 2px solid #fffa; }
.touch .face { right: var(--right); bottom: var(--bottom); width: calc(var(--s) * 2.8);
    height: calc(var(--s) * 2.8); }
.touch .face [data-button] { position: absolute; width: var(--s); height: var(--s);
    border-radius: 50%; left: calc(50% - var(--s) / 2); top: calc(50% - var(--s) / 2); }
.touch .face .b0 { top: auto; bottom: 0; }
.touch .face .b3 { top: 0; }
.touch .face .b1 { left: auto; right: 0; }
.touch .face .b2 { left: 0; }
.touch .shoulder { top: var(--top); display: flex; flex-direction: column;
    gap: calc(var(--s) * 0.2); }
.touch .shoulder.l { left: var(--left); }
.touch .shoulder.r { right: var(--right); }
.touch .shoulder [data-button], .touch .middle [data-button] { width: calc(var(--s) * 1.6);
    height: calc(var(--s) * 0.7); border-radius: calc(var(--s) * 0.35); }
.touch .middle { left: 50%; bottom: var(--bottom); transform: translateX(-50%); display: flex;
    gap: calc(var(--s) * 0.25); align-items: center; }
.touch .middle [data-button] { font-size: calc(var(--s) * 0.24); }
.touch .hide { width: calc(var(--s) * 0.7); height: calc(var(--s) * 0.7); border-radius: 50%;
    font-size: calc(var(--s) * 0.3); }
.touch.small > :not(.middle), .touch.small .middle [data-button] { display: none; }
.touch.small .hide { width: auto; padding: 0 0.8em; border-radius: calc(var(--s) * 0.35); }
/* Tall screens: the picture at the top, the buttons under it. */
@media (orientation: portrait) {
    body.playing.touching canvas { margin-top: env(safe-area-inset-top, 0px); }
    .touch { --s: clamp(44px, min(12vh, 15vw), 112px); }
    .touch .stick, .touch .face { bottom: calc(var(--bottom) + var(--s)); }
    .touch .shoulder { top: auto; bottom: calc(var(--bottom) + var(--s) * 4);
        flex-direction: row; }
}
/* Out of the way of the buttons at the top left. */
body.playing.touching #news { left: 50%; transform: translateX(-50%); }
`;

/**
 * Puts the buttons on the page, for these [number, label] pairs, and returns the TouchPad that
 * they press. Nothing shows until the page is touched.
 */
export function touchPad(buttons) {
    const pad = new TouchPad();
    if (!buttons?.length) return pad;
    const style = document.createElement('style');
    style.textContent = STYLE;
    document.head.append(style);

    const root = element('div', 'touch');
    const stick = element('div', 'stick', root);
    const ring = element('div', 'ring', stick);
    const knob = element('div', 'knob', stick);
    const groups = {
        face: element('div', 'face', root),
        l: element('div', 'shoulder l', root),
        r: element('div', 'shoulder r', root),
        middle: element('div', 'middle', root),
    };
    const hide = element('button', 'hide');
    hide.type = 'button';
    const where = (n) => (n < 4 ? 'face' : n < 8 ? (n % 2 ? 'r' : 'l') : 'middle');
    for (const [n, label] of [...buttons].sort(([a], [b]) => a - b)) {
        if (n > 11) continue;
        const button = element('div', `b${n}`, groups[where(n)]);
        button.dataset.button = n;
        button.textContent = label;
        // The one that makes them small goes between Select and Start.
        if (n === 9) groups.middle.insertBefore(hide, button);
    }
    if (!hide.parentNode) groups.middle.append(hide);
    document.body.append(root);

    let shown = false;
    let small = false;
    const pointers = new Map();
    const release = () => {
        pointers.clear();
        pad.buttons = pad.x = pad.y = 0;
        knob.style.transform = '';
        for (const button of root.querySelectorAll('.down')) button.classList.remove('down');
        pad.changed();
    };
    const showSmall = (value) => {
        small = value;
        root.classList.toggle('small', small);
        hide.textContent = small ? '▴ Buttons' : '▾';
        hide.ariaLabel = small ? 'Show the buttons' : 'Make the buttons small';
        pad.connected = shown && !small;
        release();
    };
    showSmall(false);
    hide.onclick = () => showSmall(!small);

    addEventListener('pointerdown', (e) => {
        if (e.pointerType !== 'touch' || shown) return;
        shown = true;
        document.body.classList.add('touching');
        pad.connected = !small;
        pad.changed();
    }, { capture: true });

    const buttonAt = (e) => {
        const button = document.elementFromPoint(e.clientX, e.clientY)?.closest('[data-button]');
        return root.contains(button) ? Number(button.dataset.button) : null;
    };
    const press = () => {
        let down = 0;
        for (const p of pointers.values()) if (!p.stick && p.button !== null) down |= 1 << p.button;
        pad.buttons = down;
        for (const button of root.querySelectorAll('[data-button]')) {
            button.classList.toggle('down', (down >> button.dataset.button & 1) !== 0);
        }
        pad.changed();
    };
    const moveStick = (e, p) => {
        const reach = p.radius * FULL;
        let [x, y] = [(e.clientX - p.x) / reach, (e.clientY - p.y) / reach];
        const length = Math.hypot(x, y);
        if (length > 1) [x, y] = [x / length, y / length];
        [pad.x, pad.y] = [x, y];
        knob.style.transform = `translate(${x * reach}px, ${y * reach}px)`;
        pad.changed();
    };

    root.addEventListener('pointerdown', (e) => {
        if (e.target === hide) return;
        e.preventDefault();
        // So that it is heard of when it goes elsewhere, as a mouse's would not be.
        root.setPointerCapture(e.pointerId);
        if (stick.contains(e.target)) {
            const box = ring.getBoundingClientRect();
            const p = { stick: true, x: box.left + box.width / 2, y: box.top + box.height / 2,
                radius: box.width / 2 };
            pointers.set(e.pointerId, p);
            moveStick(e, p);
        } else {
            // Sliding from one to another presses that one instead.
            pointers.set(e.pointerId, { button: buttonAt(e), since: performance.now() });
            press();
        }
    });
    root.addEventListener('pointermove', (e) => {
        const p = pointers.get(e.pointerId);
        if (p?.stick) moveStick(e, p);
        else if (p) {
            const button = buttonAt(e);
            if (button === p.button) return;
            [p.button, p.since] = [button, performance.now()];
            press();
        }
    });
    const up = (e) => {
        const p = pointers.get(e.pointerId);
        if (!p) return;
        pointers.delete(e.pointerId);
        if (p.stick) {
            pad.x = pad.y = 0;
            knob.style.transform = '';
        }
        const left = p.since + SHORTEST - performance.now();
        if (!p.stick && p.button !== null && left > 0) {
            // Held a little longer, so that the game sees it.
            const still = Symbol('released');
            pointers.set(still, p);
            setTimeout(() => {
                if (pointers.delete(still)) press();
            }, left);
        }
        press();
    };
    root.addEventListener('pointerup', up);
    root.addEventListener('pointercancel', up);
    root.addEventListener('contextmenu', (e) => e.preventDefault());
    // Its releases go elsewhere.
    addEventListener('blur', release);
    return pad;
}

function element(name, classes, parent) {
    const made = document.createElement(name);
    made.className = classes;
    parent?.append(made);
    return made;
}
