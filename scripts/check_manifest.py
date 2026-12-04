#!/usr/bin/env python3
"""Check a manifest against Elgato's published Stream Deck manifest schema (the parts of JSON Schema
it uses), and that the files it names exist in the package folder.
usage: scripts/check_manifest.py <package>.sdPlugin"""
import json, os, re, sys, urllib.request

URL = "https://schemas.elgato.com/streamdeck/plugins/manifest.json"
CACHE = os.path.join(os.path.dirname(__file__), "..", "target", "manifest.schema.json")


def load_schema():
    if not os.path.exists(CACHE):
        os.makedirs(os.path.dirname(CACHE), exist_ok=True)
        with urllib.request.urlopen(URL, timeout=30) as r, open(CACHE, "wb") as f:
            f.write(r.read())
    with open(CACHE) as f:
        return json.load(f)


def check(value, schema, root, path, errors):
    if "$ref" in schema:
        check(value, root["definitions"][schema["$ref"].split("/")[-1]], root, path, errors)
    for sub in schema.get("allOf", []):
        check(value, sub, root, path, errors)
    for key in ("anyOf", "oneOf"):
        if key in schema:
            tries = []
            for sub in schema[key]:
                found = []
                check(value, sub, root, path, found)
                tries.append(found)
            if all(tries):
                errors.extend(min(tries, key=len))
    if "if" in schema:
        found = []
        check(value, schema["if"], root, path, found)
        branch = schema.get("else" if found else "then")
        if branch:
            check(value, branch, root, path, errors)
    kinds = {"object": dict, "array": list, "string": str, "boolean": bool, "number": (int, float), "integer": int}
    kind = schema.get("type")
    if isinstance(kind, str) and not isinstance(value, kinds[kind]):
        errors.append(f"{path}: not a {kind}")
        return
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{path}: {value!r} is not one of {schema['enum']}")
    if "const" in schema and value != schema["const"]:
        errors.append(f"{path}: must be {schema['const']!r}")
    if isinstance(value, str) and "pattern" in schema and not re.search(schema["pattern"], value):
        errors.append(f"{path}: {value!r} does not match {schema['pattern']}")
    if isinstance(value, dict):
        for name in schema.get("required", []):
            if name not in value:
                errors.append(f"{path}: missing {name}")
        props = schema.get("properties", {})
        for name, item in value.items():
            if name in props:
                check(item, props[name], root, f"{path}.{name}", errors)
            elif schema.get("additionalProperties") is False:
                errors.append(f"{path}: {name} is not allowed")
    if isinstance(value, list):
        if len(value) < schema.get("minItems", 0) or len(value) > schema.get("maxItems", len(value)):
            errors.append(f"{path}: wrong number of items ({len(value)})")
        if isinstance(schema.get("items"), dict):
            for i, item in enumerate(value):
                check(item, schema["items"], root, f"{path}[{i}]", errors)


def files(manifest):
    """(path without extension, extensions) of every image and page the manifest names."""
    image, picture = (".png", ".svg", ".gif"), (".png", ".svg")
    yield manifest["Icon"], (".png",)
    if "CategoryIcon" in manifest:
        yield manifest["CategoryIcon"], picture
    for a in manifest["Actions"]:
        yield a["Icon"], picture
        for s in a["States"]:
            yield s["Image"], image
        if "PropertyInspectorPath" in a:
            yield a["PropertyInspectorPath"], ("",)


def main():
    folder = sys.argv[1]
    with open(os.path.join(folder, "manifest.json")) as f:
        manifest = json.load(f)
    schema, errors = load_schema(), []
    check(manifest, schema, schema, "manifest", errors)
    for name, extensions in files(manifest):
        if not any(os.path.isfile(os.path.join(folder, name + e)) for e in extensions):
            errors.append(f"missing file: {name} ({'/'.join(extensions)})")
    for e in dict.fromkeys(errors):
        print(e)
    print(f"{folder}: {'FAILED' if errors else 'ok'}")
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
