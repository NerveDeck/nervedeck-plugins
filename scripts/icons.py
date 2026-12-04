#!/usr/bin/env python3
"""Draw a plugin's icons from Lucide glyphs (ISC) into <plugin>/icons/, from <plugin>/icons.txt:
lines of `kind name lucide-glyph`, kind being `action` (the actions list), `key` (a key image) or
`both`. `plugin <glyph> <#colour>` makes the marketplace icon and the category icon.
A finished tile of the plugin's own (icons/app-icon.svg or icons/*-logo.svg) is used for the
marketplace icon in place of the glyph.
The results are committed: this only runs when icons change. Needs rsvg-convert.
usage: scripts/icons.py <plugin> [lucide icons folder]"""
import glob, os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT = os.path.join(HERE, "..", "..", "nervedeck", "app", "node_modules", "lucide-static", "icons")


def glyph(folder, name):
    with open(os.path.join(folder, name + ".svg")) as f:
        text = f.read()
    return re.search(r"<svg[^>]*>(.*)</svg>", text, re.S).group(1).strip()


def svg(size, body, scale, x, y, back=""):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{back}'
            f'<g transform="translate({x} {y}) scale({scale})" fill="none" stroke="#fff" stroke-width="2" '
            f'stroke-linecap="round" stroke-linejoin="round">{body}</g></svg>\n')


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


def main():
    plugin = os.path.join(HERE, "..", sys.argv[1])
    lucide = sys.argv[2] if len(sys.argv) > 2 else DEFAULT
    out = os.path.join(plugin, "icons")
    with open(os.path.join(plugin, "icons.txt")) as f:
        lines = [l.split() for l in f if l.strip() and not l.startswith("#")]
    for kind, name, *rest in lines:
        if kind == "plugin":
            body, colour = glyph(lucide, name), rest[0]
            back = f'<rect width="256" height="256" rx="56" fill="{colour}"/>'
            tiles = glob.glob(os.path.join(out, "app-icon.svg")) + sorted(glob.glob(os.path.join(out, "*-logo.svg")))
            source = os.path.join(out, "plugin.svg")
            write(source, open(tiles[0]).read() if tiles else svg(256, body, 6.5, 50, 50, back))
            for px, suffix in ((256, ""), (512, "@2x")):
                subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), source, "-o", os.path.join(out, f"plugin{suffix}.png")], check=True)
            os.remove(source)
            write(os.path.join(out, "category.svg"), svg(28, body, 1, 2, 2))
            continue
        body = glyph(lucide, rest[0])
        if kind in ("action", "both"):
            write(os.path.join(out, "actions", name + ".svg"), svg(20, body, 0.75, 1, 1))
        if kind in ("key", "both"):
            # The glyph sits high: the title is drawn along the bottom.
            write(os.path.join(out, "keys", name + ".svg"), svg(72, body, 1.5, 18, 6))


if __name__ == "__main__":
    main()
