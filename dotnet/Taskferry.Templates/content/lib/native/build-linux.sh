#!/bin/sh
# Builds the crate for Linux inside a container; used by .github/workflows/build.yml. To run it yourself:
#   docker run --rm -v "$PWD/native:/native" rust:1-alpine sh /native/build-linux.sh aarch64-unknown-linux-musl
set -eu
triple=$1
cd "$(dirname "$0")"
if ! command -v cargo >/dev/null; then
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
fi
case $triple in
  *-musl)
    apk add --no-cache musl-dev
    # A cdylib must use the system's musl, not a static copy.
    export RUSTFLAGS="-C target-feature=-crt-static"
    ;;
esac
cargo build --release --target "$triple"
# The container runs as root; let the host user read and delete the output.
chmod -R a+rwX target
