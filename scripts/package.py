"""The packaging half of package.sh (see there)."""
import glob, json, os, platform, shutil, stat, subprocess, sys, zipfile

# Without a host binary (the release job) every platform comes from the cross builds in target/<triple>/.
name = sys.argv[1]
host_bin = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
HOST = {"Linux": "linux", "Windows": "windows", "Darwin": "mac"}[platform.system()]
# manifest key -> (platform, the cross builds to look for)
CODE_PATHS = {
    "CodePathWin": ("windows", [f"target/x86_64-pc-windows-msvc/release/{name}.exe"]),
    "CodePathMac": ("mac", [f"target/universal-apple-darwin/release/{name}", f"target/aarch64-apple-darwin/release/{name}"]),
    "CodePathLinux": ("linux", [f"target/x86_64-unknown-linux-gnu/release/{name}"]),
}


def bundle(beside):
    """Put the libraries of <plugin>/bundle-linux.txt beside the program, which falls back to them. A release
    takes them from the build machine (target/lib-linux/), a local package from this system."""
    listed = f"{name}/bundle-linux.txt"
    if not os.path.isfile(listed):
        return
    with open(listed) as f:
        libraries = f.read().split()
    for library in libraries:
        places = ("target/lib-linux", "/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib")
        found = next((p for p in (os.path.join(d, library) for d in places) if os.path.isfile(p)), None)
        if not found:
            sys.exit(f"{name}: {library} is to be packaged, and isn't on this system")
        shutil.copy(found, os.path.join(beside, library))


def assemble(out, manifest):
    """Write the package folder; returns the platforms it has a binary for."""
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    with open(os.path.join(out, "manifest.json"), "w") as f:
        json.dump(manifest, f, indent=2, ensure_ascii=False)
    have = []
    for key, (plat, cross) in CODE_PATHS.items():
        if key not in manifest:
            continue
        source = host_bin if host_bin and plat == HOST else next((p for p in cross if os.path.isfile(p)), None)
        if not source:
            continue
        dest = os.path.join(out, manifest[key])
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        shutil.copy(source, dest)
        os.chmod(dest, os.stat(dest).st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        have.append(plat)
        if plat == "linux":
            bundle(os.path.dirname(dest))
    # The plugin's own folders, and the settings-page script and style every plugin shares.
    for folder in ("icons", "ui", "layouts", "licenses"):
        if os.path.isdir(f"{name}/{folder}"):
            shutil.copytree(f"{name}/{folder}", os.path.join(out, folder))
    if os.path.isdir(os.path.join(out, "ui")):
        shutil.copytree("common/ui", os.path.join(out, "ui"), dirs_exist_ok=True)
    for extra in glob.glob(f"{name}/??.json") + glob.glob(f"{name}/??_??.json") + glob.glob(f"{name}/readme.md"):
        shutil.copy(extra, out)
    return have


def zip_folder(folder, dest):
    top = os.path.basename(folder)
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        for root, _, files in os.walk(folder):
            for f in sorted(files):
                p = os.path.join(root, f)
                info = zipfile.ZipInfo.from_file(p, os.path.join(top, os.path.relpath(p, folder)))
                info.compress_type = zipfile.ZIP_DEFLATED
                with open(p, "rb") as src:
                    z.writestr(info, src.read())


with open(f"{name}/manifest.json") as f:
    manifest = json.load(f)
uuid = manifest["UUID"]
out = f"{name}/dist/{uuid}.sdPlugin"
have = assemble(out, manifest)
if host_bin and HOST not in have:
    sys.exit(f"{name} does not run on {HOST}")
wanted = {"mac" if o["Platform"] == "mac" else o["Platform"] for o in manifest["OS"]}
if not host_bin and wanted - set(have):
    sys.exit(f"{name}: no binary for {', '.join(sorted(wanted - set(have)))}")
zip_folder(out, f"{name}/dist/{uuid}.ndplugin")
print(out, f"{name}/dist/{uuid}.ndplugin", sep="\n")

# Stream Deck runs on Windows and macOS only: the same manifest without the Linux entries.
stream_deck = {k: v for k, v in manifest.items() if k != "CodePathLinux"}
stream_deck["OS"] = [o for o in manifest["OS"] if o["Platform"] != "linux"]
# A device plugin brings hardware through a NerveDeck extension: there is nothing for Stream Deck.
if stream_deck["OS"] and "Devices" not in manifest:
    out = f"{name}/dist/streamdeck/{uuid}.sdPlugin"
    have = assemble(out, stream_deck)
    print(out)
    subprocess.run([sys.executable, "-I", "scripts/check_manifest.py", out], check=True)
    dest = f"{name}/dist/streamdeck/{uuid}.streamDeckPlugin"
    if os.path.exists(dest):
        os.remove(dest)
    if have:
        zip_folder(out, dest)
        print(dest)
    else:
        print("no Windows or macOS binary here: Stream Deck package not zipped")
