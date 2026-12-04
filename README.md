# NerveDeck plugins

NerveDeck's own plugins, written in Rust with [nervedeck-sdk](https://github.com/NerveDeck/nervedeck-sdk)
on the Stream Deck plugin contract: keys and dials.

Check out the SDK next to this repository (`../nervedeck-sdk`).

```sh
cargo test --workspace
scripts/package.sh clocks     # clocks/dist/<uuid>.ndplugin
```

## Releasing

Bump the plugin's `version` in its `Cargo.toml` and `manifest.json` and merge to `master`. The release
workflow builds every plugin without a `<dir>-v<version>` release, publishes one release each, and the
[catalog](https://github.com/NerveDeck/nervedeck-registry) picks it up.

A plugin that needs a companion (an add-on inside another app) names it in `<dir>/companions.json`:
`[{ "name": "…", "url": "https://github.com/NerveDeck/…" }]`.
