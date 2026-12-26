// The ring's rules: `node --test radial/web-test/*.test.mjs` (outside web/, which is built into the program).
import assert from "node:assert/strict";
import { test } from "node:test";
import { Aim, DISTANCE, MIDDLE, Notches, REACH, SLOTS, direction, fraction, steps, towards } from "../web/ring.js";

test("a slot is where it is drawn", () => {
  for (let i = 0; i < SLOTS; i++) {
    const { x, y } = direction(i);
    assert.equal(towards(x * DISTANCE, y * DISTANCE), i);
    // And a little to both sides of it.
    for (const off of [-0.35, 0.35]) assert.equal(towards(x * 100 - y * 100 * off, y * 100 + x * 100 * off), i);
  }
  assert.deepEqual([towards(0, -1), towards(1, 0), towards(0, 1), towards(-1, 0)], [0, 2, 4, 6]);
  assert.equal(towards(-0.01, -1), 0, "both sides of the top");
});

test("nothing is picked before the pointer has moved", () => {
  const aim = new Aim();
  // The ring was moved away from the edge of the screen: the pointer is not in its middle.
  assert.equal(aim.move(-120, 0), false);
  assert.equal(aim.slot, null);
  aim.move(-118, 3);
  assert.equal(aim.on, null, "a shaking hand");
  assert.equal(aim.move(-110, 0), true);
  assert.equal(aim.slot, 6);
  aim.settle();
  assert.deepEqual([aim.slot, aim.inMiddle], [null, false], "a folder opened under it");
  aim.move(-109, 0);
  assert.equal(aim.slot, null);
  aim.move(-60, 0);
  assert.equal(aim.slot, 6);
});

test("a quick pointer is on a slot before the page hears of it", () => {
  const aim = new Aim();
  aim.settle();
  aim.start(0, 0);
  assert.equal(aim.move(79, -79), true, "the first that is heard");
  assert.equal(aim.slot, 1);

  // Beside the ring, which was moved away from the corner: it did not move.
  const corner = new Aim(true);
  corner.start(159, -159);
  assert.equal(corner.move(159, -159), false);
  assert.deepEqual([corner.slot, corner.inMiddle], [null, false]);
  corner.settle();
  corner.move(155, -158);
  assert.equal(corner.slot, null, "nor since a folder opened");
});

test("the middle and the outside are no slots", () => {
  const aim = new Aim();
  aim.move(0, 0);
  assert.deepEqual([aim.on, aim.inMiddle], [null, true]);
  aim.move(0, MIDDLE - 1);
  assert.equal(aim.on, "middle");
  aim.move(0, MIDDLE + 1);
  assert.equal(aim.slot, 4);
  aim.move(0, REACH + 1);
  assert.deepEqual([aim.on, aim.slot], ["outside", null]);
  aim.held = true;
  aim.move(0, 900);
  assert.equal(aim.slot, 4, "with the shortcut held, only the direction counts");
});

test("a wheel's notches, whole and in parts", () => {
  const wheel = new Notches();
  assert.equal(wheel.add(120), 1);
  assert.equal(wheel.add(-240), -2);
  assert.deepEqual([wheel.add(50), wheel.add(50), wheel.add(50)], [0, 0, 1]);
  assert.ok(!wheel.add(-100), "the rest of the other way does not count");
  assert.equal(wheel.add(-20), -1);
});

test("how far a dial is turned", () => {
  assert.equal(fraction({ value: 25, min: 0, max: 100 }), 0.25);
  assert.equal(fraction({ value: -5, min: 0, max: 10 }), 0);
  assert.equal(fraction({ value: 5, min: 5, max: 5 }), null);
  assert.equal(fraction(undefined), null);
});

test("the pictures of an animated icon", () => {
  const { cols, rows, total, list } = steps({ frames: 3, cols: 2, delays_ms: [100, 300, 0] });
  assert.deepEqual([cols, rows, total], [2, 2, 500]);
  assert.deepEqual(list, [{ offset: 0, column: 0, row: 0 }, { offset: 0.2, column: 1, row: 0 }, { offset: 0.8, column: 0, row: 1 }]);
});
