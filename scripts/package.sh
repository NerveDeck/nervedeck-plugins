#!/bin/sh
# Build a plugin and package it:
#   <plugin>/dist/<uuid>.sdPlugin/ + <uuid>.ndplugin                          for NerveDeck
#   <plugin>/dist/streamdeck/<uuid>.sdPlugin/ + <uuid>.streamDeckPlugin       for Stream Deck (Windows / macOS plugins)
# Binaries built for other platforms are picked up from target/<triple>/release/ when present; a
# Stream Deck package without a Windows or macOS binary is only good for checking, and is not zipped.
# Low priority on purpose. usage: scripts/package.sh <plugin crate>
set -e
cd "$(dirname "$0")/.."
name=${1:?plugin crate name}
nice -n 19 cargo build --release -p "$name" ${CARGO_JOBS:+-j $CARGO_JOBS}
bin=target/release/$name
[ -f "$bin.exe" ] && bin="$bin.exe"
exec python3 -I scripts/package.py "$name" "$bin"
