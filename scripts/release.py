#!/usr/bin/env python3
"""Releases. A plugin's version is the one in its Cargo.toml (manifest.json says the same); a plugin
with no release tagged <dir>-v<version> yet is built and released on the next push to master.

usage: release.py check                 every manifest version matches its Cargo.toml
       release.py plan <tags file>      GitHub Actions outputs: what to build, per OS
       release.py publish <sha> <dir>...  package each from target/<triple>/release/ and release it
"""
import json, os, subprocess, sys, tomllib

# manifest platform -> (runner, Rust targets)
BUILD = {
    "windows": ("windows-latest", "x86_64-pc-windows-msvc"),
    "mac": ("macos-latest", "aarch64-apple-darwin x86_64-apple-darwin"),
    "linux": ("ubuntu-22.04", "x86_64-unknown-linux-gnu"),  # glibc 2.35: Debian 12+, Ubuntu 22.04+, Arch
}
OS_NAME = {"windows": "windows", "mac": "macos", "linux": "linux"}


def load(path):
    with open(path, "rb") as f:
        return tomllib.load(f) if path.endswith(".toml") else json.load(f)


def plugins():
    """(dir, version, manifest) of every plugin in the workspace."""
    for d in load("Cargo.toml")["workspace"]["members"]:
        if os.path.isfile(f"{d}/manifest.json"):
            yield d, load(f"{d}/Cargo.toml")["package"]["version"], load(f"{d}/manifest.json")


def check():
    bad = [f"{d}: Cargo.toml {v}, manifest {m['Version']}" for d, v, m in plugins() if m["Version"] != f"{v}.0"]
    if bad:
        sys.exit("\n".join(bad))


def plan(tags_file):
    check()
    with open(tags_file) as f:
        tags = set(f.read().split())
    todo = [(d, m) for d, v, m in plugins() if f"{d}-v{v}" not in tags]
    include = []
    for plat, (runner, targets) in BUILD.items():
        names = [d for d, m in todo if any(o["Platform"] == plat for o in m["OS"])]
        if names:
            include.append({"os": OS_NAME[plat], "runner": runner, "targets": targets, "plugins": " ".join(names)})
    print(f"matrix={json.dumps({'include': include})}")
    print(f"plugins={' '.join(d for d, _ in todo)}")


def entry(d, version, manifest, built):
    """What the registry's catalog says about this release."""
    actions = {}
    for a in manifest.get("Actions", []):
        if a.get("VisibleInActionsList", True) is False:
            continue
        controllers = a.get("Controllers", ["Keypad"])
        kind = "key-dial" if {"Keypad", "Encoder"} <= set(controllers) else "dial" if "Encoder" in controllers else "key"
        actions[a["UUID"].removeprefix(manifest["UUID"] + ".")] = {"type": kind, "label": a["Name"], "icon": None, "platforms": built}
    companions = load(f"{d}/companions.json") if os.path.isfile(f"{d}/companions.json") else []
    icon = next((f"{d}/{manifest['Icon']}{e}" for e in (".svg", ".png") if os.path.isfile(f"{d}/{manifest['Icon']}{e}")), None)
    return {
        "schema": 3, "id": d, "uuid": manifest["UUID"], "name": manifest["Name"], "version": version,
        "description": manifest.get("Description", ""), "author": manifest.get("Author"), "platforms": built,
        "icon": icon, "actions": actions, "companions": companions,
    }


def notes(d):
    """The top `## ` section of the plugin's CHANGELOG.md."""
    if not os.path.isfile(f"{d}/CHANGELOG.md"):
        return None
    with open(f"{d}/CHANGELOG.md") as f:
        sections = ("\n" + f.read()).split("\n## ")[1:]
    return sections[0].split("\n", 1)[-1].strip() if sections else None


def publish(sha, names):
    known = {d: (v, m) for d, v, m in plugins()}
    os.makedirs("out", exist_ok=True)
    failed = []
    for d in names:
        version, manifest = known[d]
        tag = f"{d}-v{version}"
        # A missing platform (its build failed) holds only this plugin back.
        if subprocess.run([sys.executable, "-I", "scripts/package.py", d]).returncode:
            failed.append(d)
            continue
        built = sorted(OS_NAME[o["Platform"]] for o in manifest["OS"])
        meta = f"out/{d}.json"
        with open(meta, "w") as f:
            json.dump(entry(d, version, manifest, built), f, indent=2, ensure_ascii=False)
        uuid = manifest["UUID"]
        files = [f"{d}/dist/{uuid}.ndplugin", meta]
        files += [p for p in (f"{d}/dist/streamdeck/{uuid}.streamDeckPlugin", f"{d}/readme.md") if os.path.isfile(p)]
        body = notes(d) or f"{manifest['Name']} {version} for {', '.join(built)}."
        subprocess.run(["gh", "release", "create", tag, *files, "--target", sha, "--title", f"{manifest['Name']} {version}",
                        "--notes", body, "--latest=false"], check=True)
    if failed:
        sys.exit(f"not released: {' '.join(failed)}")


if __name__ == "__main__":
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "check":
        check()
    elif cmd == "plan":
        plan(args[0])
    elif cmd == "publish":
        publish(args[0], args[1:])
    else:
        sys.exit(__doc__)
