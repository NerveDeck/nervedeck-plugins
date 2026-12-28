# NerveDeck plugins

[![CI](https://github.com/NerveDeck/nervedeck-plugins/actions/workflows/ci.yml/badge.svg)](https://github.com/NerveDeck/nervedeck-plugins/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/NerveDeck/nervedeck-plugins?display_name=tag)](https://github.com/NerveDeck/nervedeck-plugins/releases)
[![Downloads](https://img.shields.io/github/downloads/NerveDeck/nervedeck-plugins/total)](https://github.com/NerveDeck/nervedeck-plugins/releases)
[![License](https://img.shields.io/badge/license-AGPL--3.0-blue)](LICENSE)
[![Stars](https://img.shields.io/github/stars/NerveDeck/nervedeck-plugins?style=flat)](https://github.com/NerveDeck/nervedeck-plugins/stargazers)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-buy_me_a_coffee-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/codewrath)
[![GitHub Sponsors](https://img.shields.io/badge/GitHub_Sponsors-sponsor-EA4AAA?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/HarshalKudale)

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

## Credentials

NerveDeck ships no API keys, OAuth client IDs or secrets, and runs no token service. A plugin that
talks to an account-based web service asks for **your own** credentials under Connection and keeps
secrets in the OS credential store. Nothing is baked in at build time; CI fails on
`option_env!` credentials and on a `build.rs` that reads `.env` (`scripts/check_no_baked_credentials.sh`).

## Removed plugins

- **Voicemod** (2.0.0 was the last release): it needed a Voicemod client key that only NerveDeck held.
  Voicemod runs on Windows and macOS only, where Voicemod's own Stream Deck plugin works in NerveDeck:
  install it from a file.

## License

GNU AGPL 3.0 or later, see [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md). Contributions go under the
[CLA](https://github.com/NerveDeck/.github/blob/master/CLA.md). "NerveDeck" is a trademark, see
[TRADEMARKS](https://github.com/NerveDeck/.github/blob/master/TRADEMARKS.md).
