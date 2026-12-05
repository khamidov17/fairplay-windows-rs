#!/usr/bin/env bash
set -euo pipefail
fairplay_cargo_bin="${CARGO_HOME:?CARGO_HOME must point to the supplied toolchain}/bin"
fairplay_repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$fairplay_cargo_bin:$PATH"
export RUSTC="$fairplay_cargo_bin/rustc"
export RUSTDOC="$fairplay_cargo_bin/rustdoc"
export CARGO_HOME="$fairplay_repo/.cargo-cache"
cd -- "$fairplay_repo"
exec "$fairplay_cargo_bin/cargo" "$@"
