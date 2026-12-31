// node --test rust/wasm/*.test.mjs
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { SoundRing } from './sound-ring.mjs';

test('frames come out as they went in, left and right', () => {
    const ring = new SoundRing(SoundRing.memory());
    ring.write(Int16Array.of(16384, -16384, 0, 8192), 22050);
    assert.equal(ring.rate(), 22050);
    assert.equal(ring.waiting(), 2);
    assert.deepEqual([ring.read(), ring.read()], [[0.5, -0.5], [0, 0.25]]);
    assert.equal(ring.waiting(), 0);
});

test('no more than 0.15 s waits, however far ahead the game runs', () => {
    const ring = new SoundRing(SoundRing.memory());
    const buffer = new Int16Array(2 * 192).fill(1);
    for (let i = 0; i < 1000; i++) ring.write(buffer, 22050);
    assert.ok(ring.waiting() <= 22050 * 0.15 && ring.waiting() > 22050 * 0.15 - 192);
});

test('it goes round', () => {
    const ring = new SoundRing(SoundRing.memory());
    const buffer = new Int16Array(2 * 192);
    for (let n = 0; n < 2000; n++) {
        buffer.fill(n % 1000);
        ring.write(buffer, 22050);
        for (let i = 0; i < 192; i++) assert.equal(ring.read()[0], (n % 1000) / 32768);
    }
    assert.equal(ring.waiting(), 0);
});
