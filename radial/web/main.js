// The menu's page. It draws what the plugin tells it (`menu` events) and tells it what the user does
// (`say`); what that means is decided in session.rs. It is loaded once and stays, so it keeps nothing of
// an opening that is over.
import { Aim, DISTANCE, Notches, ROOM, SLOTS, SLOT_SIZE, direction, fraction, steps } from "./ring.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const menu = document.getElementById("menu");
const el = (tag, className, parent, text) => {
  const made = document.createElement(tag);
  made.className = className;
  if (text != null) made.textContent = text;
  parent?.append(made);
  return made;
};
const say = (what, more) => invoke("say", { what: { say: what, session: open?.session, ...more } }).catch((e) => console.error(what, e));
addEventListener("error", (e) => say("problem", { text: `${e.message} (${e.filename}:${e.lineno})` }));
addEventListener("unhandledrejection", (e) => say("problem", { text: String(e.reason) }));

// ── The parts of the ring, made once ────────────────────────────────────────

const style = document.documentElement.style;
for (const [name, px] of Object.entries({ distance: DISTANCE, slot: SLOT_SIZE, room: ROOM })) style.setProperty(`--${name}`, `${px}px`);

const ring = el("div", "ring", menu);
const pointer = el("div", "pointer", ring);
const slots = Array.from({ length: SLOTS }, (_, i) => {
  const { x, y } = direction(i);
  const at = el("div", "slot", ring);
  at.style.setProperty("--x", x.toFixed(4));
  at.style.setProperty("--y", y.toFixed(4));
  return { at, tile: "" };
});
const middle = el("div", "middle", ring);
const note = el("div", "note", ring);

// ── What is on the screen ───────────────────────────────────────────────────

/// The opening: { session, tiles, page, start, stale }, or null. `start` is where the pointer was as it was
/// summoned, until the pointer is heard of; `stale` is where it is not (both as parts of the window).
let open = null;
let aim = new Aim();
const notches = new Notches();
/// Icon id → data URL. The host sends each once per opening.
let images = {};
/// The middle button is down on a dial.
let pressing = false;
/// The left button went down in this opening.
let clicking = false;

const SVG = {
  check: "M20 6 9 17l-5-5",
  "triangle-alert": "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3M12 9v4M12 17h.01",
};

function mark(name, className, parent) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", className);
  svg.append(document.createElementNS("http://www.w3.org/2000/svg", "path"));
  svg.firstChild.setAttribute("d", SVG[name]);
  parent.append(svg);
}

/// The host's picture, or the first letter where there is none.
function drawIcon(tile, parent) {
  const box = el("div", "icon", parent);
  const { icon } = tile;
  if (!icon) {
    if (tile.kind === "back") box.textContent = "‹";
    else box.textContent = [...(tile.title ?? "")][0]?.toUpperCase() ?? "";
    box.classList.add("letter");
    return;
  }
  // A picture of its own may fill its round place: in its colour, or to the edge.
  if (icon.mode) box.dataset.mode = icon.mode;
  if (icon.mode === "fill") box.style.background = icon.fill;
  if (!icon.image) box.classList.add("glyph");
  const img = document.createElement("img");
  img.draggable = false;
  img.alt = "";
  img.dataset.image = icon.id;
  if (images[icon.id]) img.src = images[icon.id];
  if (!(icon.frames > 1)) {
    box.append(img);
    return;
  }
  const { cols, rows, total, list } = steps(icon);
  const clip = el("div", "clip", box);
  clip.style.aspectRatio = `${icon.w} / ${icon.h}`;
  img.style.cssText = `width:${cols * 100}%;height:${rows * 100}%`;
  clip.append(img);
  const frames = list.map(({ offset, column, row }) => ({ offset, easing: "step-end", transform: `translate(${(-column * 100) / cols}%, ${(-row * 100) / rows}%)` }));
  img.animate([...frames, { ...frames.at(-1), offset: 1 }], { duration: total, iterations: Infinity });
}

function drawSlot(i, tile) {
  const { at } = slots[i];
  const same = JSON.stringify(tile);
  if (slots[i].tile === same) return;
  slots[i].tile = same;
  at.replaceChildren();
  at.dataset.kind = tile.kind;
  at.classList.toggle("error", !!tile.error);
  at.classList.toggle("busy", !!tile.busy);
  if (tile.kind === "empty") return;
  const disc = el("div", "disc", at);
  drawIcon(tile, disc);
  const part = tile.kind === "dial" ? fraction(tile.bar) : null;
  if (part !== null) el("div", "level", disc).style.setProperty("--part", part);
  if (SVG[tile.badge]) mark(tile.badge, `badge ${tile.badge}`, at);
  el("div", "key", at, i + 1);
}

/// The middle says what the pointer is towards.
function drawMiddle() {
  const slot = aim.slot;
  const tile = slot === null ? null : open.tiles[slot];
  const chosen = tile && tile.kind !== "empty" ? tile : null;
  slots.forEach(({ at }, i) => at.classList.toggle("on", chosen !== null && i === slot));
  menu.classList.toggle("aimed", chosen !== null);
  if (chosen) pointer.style.setProperty("--turn", `${turnTo(slot)}deg`);
  const dial = chosen?.kind === "dial";
  middle.classList.toggle("dial", dial);
  middle.classList.toggle("on", aim.inMiddle);
  middle.replaceChildren();
  if (dial) {
    const part = fraction(chosen.bar);
    if (part !== null) el("div", "scale", middle).style.setProperty("--part", part);
    drawIcon(chosen, middle);
    if (chosen.value_text) el("div", "value", middle, chosen.value_text);
    if (chosen.title) el("div", "title", middle, chosen.title);
  } else if (chosen) {
    el("div", "title", middle, chosen.title ?? "");
  } else {
    // What a click here does.
    mark(open.back ? "back" : "close", "way-out", middle);
  }
  note.textContent = chosen?.error ?? "";
  note.hidden = !chosen?.error;
}
Object.assign(SVG, { close: "M18 6 6 18M6 6l12 12", back: "M19 12H5M12 19l-7-7 7-7" });

/// The angle of slot `i`, the short way round from where the arc is.
let turned = 0;
function turnTo(i) {
  const angle = (i * 360) / SLOTS;
  turned = angle + Math.round((turned - angle) / 360) * 360;
  return turned;
}

function drawView(view) {
  open.tiles = Array.from({ length: SLOTS }, (_, i) => view.tiles.find((t) => t.col === i) ?? { kind: "empty" });
  open.back = !!view.back;
  const page = JSON.stringify([view.profile, view.folder]);
  if (page !== open.page) {
    // Another ring in the same place: it comes up as if it had just opened.
    open.page = page;
    aim.settle();
    ring.getAnimations().forEach((a) => a.cancel());
    ring.animate([{ opacity: 0, transform: "scale(0.88)" }, { opacity: 1, transform: "none" }], { duration: 130, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
  }
  open.tiles.forEach((tile, i) => drawSlot(i, tile));
  drawMiddle();
}

// ── What the plugin tells ───────────────────────────────────────────────────

const told = {
  open({ session, hold, at: [x, y], known, stale, view }) {
    told.close();
    open = { session, start: known ? [x, y] : null, stale };
    aim = new Aim(hold);
    ring.style.setProperty("--at-x", `${x * 100}%`);
    ring.style.setProperty("--at-y", `${y * 100}%`);
    menu.hidden = false;
    drawView(view);
    // The frame after the next one is on the screen for certain.
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (open?.session === session) say("drawn");
    }));
  },
  view({ view }) {
    if (open) drawView(view);
  },
  tiles({ tiles }) {
    if (!open) return;
    for (const tile of tiles) {
      if (!(tile.col in open.tiles)) continue;
      open.tiles[tile.col] = tile;
      drawSlot(tile.col, tile);
    }
    drawMiddle();
  },
  images({ images: more }) {
    Object.assign(images, more);
    for (const img of menu.querySelectorAll("img:not([src])")) if (images[img.dataset.image]) img.src = images[img.dataset.image];
  },
  /// The pointer, where the page does not hear of it itself.
  pointer({ at: [x, y] }) {
    move(x * innerWidth, y * innerHeight);
  },
  release({ at }) {
    if (!open) return;
    if (at) told.pointer({ at });
    const place = aim.slot;
    // It may stay open now (a folder), and then it is like any other.
    aim.held = false;
    say("release", { place });
  },
  close() {
    open = null;
    pressing = clicking = false;
    notches.part = 0;
    images = {};
    menu.hidden = true;
    for (const slot of slots) {
      slot.tile = "";
      slot.at.replaceChildren();
      slot.at.className = "slot";
    }
    middle.replaceChildren();
    note.hidden = true;
  },
};

// ── What the user does ──────────────────────────────────────────────────────

function move(x, y) {
  if (!open) return;
  const box = ring.getBoundingClientRect();
  if (open.start) {
    // Not as it opened: the window may not have had its size yet.
    aim.start(open.start[0] * innerWidth - box.x, open.start[1] * innerHeight - box.y);
    open.start = null;
  }
  if (aim.move(x - box.x, y - box.y)) {
    notches.part = 0;
    drawMiddle();
  }
}

/// XWayland does not know where the pointer went over other windows. As the menu comes up under it, it first
/// says the last place it knows: that is no movement. (A button is only ever pressed where the pointer is.)
function outdated(x, y) {
  if (!open?.stale) return false;
  if (Math.abs(x - open.stale[0] * innerWidth) < 1 && Math.abs(y - open.stale[1] * innerHeight) < 1) return true;
  open.stale = null;
  return false;
}

/// A dial's own number, while the pointer is towards one.
const dialAt = () => (open && aim.slot !== null && open.tiles[aim.slot].kind === "dial" ? aim.slot : null);

// Everything is done when a button is let go of: the app below would get the rest of a click that closes.
addEventListener("pointermove", (e) => outdated(e.clientX, e.clientY) || move(e.clientX, e.clientY));
addEventListener("pointerdown", (e) => {
  move(e.clientX, e.clientY);
  if (e.button === 0) clicking = true;
  menu.classList.toggle("down", clicking);
  if (e.button === 1 && dialAt() !== null) {
    pressing = true;
    say("press", { place: dialAt(), down: true });
  }
});
addEventListener("pointerup", (e) => {
  move(e.clientX, e.clientY);
  if (!open) return;
  if (e.button === 1 && pressing) {
    pressing = false;
    say("press", { place: 0, down: false });
  } else if (e.button === 2) {
    say("leave");
  } else if (e.button === 0 && clicking) {
    clicking = false;
    menu.classList.remove("down");
    if (aim.slot !== null) say("pick", { place: aim.slot });
    else if (aim.inMiddle && open.back) say("pick", { place: 0 });
    else if (aim.inMiddle || aim.on === "outside") say("leave");
  }
});
addEventListener("wheel", (e) => {
  e.preventDefault();
  const place = dialAt();
  if (place === null) return;
  const ticks = notches.add(e.wheelDeltaY);
  if (ticks) say("turn", { place, ticks });
}, { passive: false });
addEventListener("contextmenu", (e) => e.preventDefault());

await listen("menu", ({ payload }) => told[payload.do]?.(payload));
say("ready");
