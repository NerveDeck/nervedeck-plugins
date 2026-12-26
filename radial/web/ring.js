// The ring's rules, without a page: what the pointer is towards, and what a wheel and a dial add up to.
// Slot 0 is at the top, the others follow clockwise. Everything is in CSS pixels from the ring's middle.

export const SLOTS = 8;
/// The middle of a slot, and how big it is.
export const DISTANCE = 112;
export const SLOT_SIZE = 52;
/// Closer than this the pointer is on the middle, which is no slot.
export const MIDDLE = 46;
/// Further than this it has left the menu: a click there closes it. Much further than the slots, so a quick
/// move in their direction is enough.
export const REACH = 240;
/// The room the ring needs to every side of the window.
export const ROOM = DISTANCE + SLOT_SIZE / 2 + 26;
/// How far the pointer has to move before it is towards anything.
const STILL = 8;

/// Where slot `i` is from the middle, as a part of its distance.
export function direction(i) {
  const angle = (i * 2 * Math.PI) / SLOTS;
  return { x: Math.sin(angle), y: -Math.cos(angle) };
}

/// The slot in the direction (dx, dy).
export function towards(dx, dy) {
  return (Math.round((Math.atan2(dx, -dy) * SLOTS) / (2 * Math.PI)) + SLOTS) % SLOTS;
}

/// Follows the pointer. What it is on is `on`: a slot's number, "middle", "outside", or null for as long
/// as it has not moved since the ring came up under it (so a folder that opens does not pick right away).
/// The first the page hears of a quick pointer can be that it is on a slot already: where it was as the ring
/// came up is told to `start`.
export class Aim {
  /// `held`: the shortcut is down, and then the direction counts at any distance.
  constructor(held = false) {
    this.held = held;
    this.settle();
  }

  /// What is under the pointer is new.
  settle() {
    this.from = this.at;
    this.on = null;
  }

  /// The pointer was at (x, y) as the ring came up. Before the first `move`.
  start(x, y) {
    this.at ??= { x, y };
    this.from ??= this.at;
  }

  /// The pointer is at (x, y) now. True when it is on something else than before.
  move(x, y) {
    this.at = { x, y };
    this.from ??= this.at;
    const before = this.on;
    if (this.on === null && Math.hypot(x - this.from.x, y - this.from.y) < STILL) return false;
    const distance = Math.hypot(x, y);
    this.on = distance < MIDDLE ? "middle" : distance > REACH && !this.held ? "outside" : towards(x, y);
    return this.on !== before;
  }

  /// The slot it is towards, or null.
  get slot() {
    return typeof this.on === "number" ? this.on : null;
  }

  /// It is on the middle, also when it has not moved since the ring came up around it.
  get inMiddle() {
    return this.on === "middle" || (this.on === null && !!this.at && Math.hypot(this.at.x, this.at.y) < MIDDLE);
  }
}

/// Counts a wheel's notches: a whole one is 120, whatever the browser makes of it in pixels, and a smooth
/// wheel or a touchpad sends parts of one. Away from you is right.
export class Notches {
  part = 0;

  add(delta) {
    // Turning back starts afresh.
    if (Math.sign(delta) !== Math.sign(this.part)) this.part = 0;
    this.part += delta;
    const whole = Math.trunc(this.part / 120);
    this.part -= whole * 120;
    return whole;
  }
}

/// How far along its range a dial is (0 to 1), or null when it has none.
export function fraction(bar) {
  if (!bar || !(bar.max > bar.min)) return null;
  return Math.min(1, Math.max(0, (bar.value - bar.min) / (bar.max - bar.min)));
}

/// How long each picture of an animated icon shows, as offsets of the whole. `icon` has `frames` of them in
/// rows of `cols`.
export function steps(icon) {
  const cols = Math.max(1, Math.min(icon.cols ?? icon.frames, icon.frames));
  const rows = Math.ceil(icon.frames / cols);
  const delays = Array.from({ length: icon.frames }, (_, i) => icon.delays_ms?.[i] || 100);
  const total = delays.reduce((a, b) => a + b, 0);
  let at = 0;
  const list = delays.map((delay, i) => {
    const step = { offset: at / total, column: i % cols, row: Math.floor(i / cols) };
    at += delay;
    return step;
  });
  return { cols, rows, total, list };
}
