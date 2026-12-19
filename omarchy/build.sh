#!/usr/bin/env bash
# Cross-compile the patched Waku UI and daemon for aarch64 Linux on an x86_64 Docker host.
# usage: omarchy/build.sh, with WAKU_BUILD_HOST=<ssh host> set in the environment or in
# omarchy/local.env (gitignored, so the host stays out of the repo).
# Leaves the binaries in omarchy/out/; omarchy/install.sh puts them in place.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [ -z "${WAKU_BUILD_HOST:-}" ] && [ -f "$here/local.env" ]; then . "$here/local.env"; fi
host=${WAKU_BUILD_HOST:?set WAKU_BUILD_HOST in the environment or in omarchy/local.env}
src=$(cd "$here/.." && pwd)
ssh "$host" 'mkdir -p ~/waku-build/src'
rsync -a "$here/Dockerfile" "$here/square.pl" "$host:waku-build/"
rsync -a --delete --exclude .git --exclude node_modules --exclude target --exclude /apps --exclude /omarchy/out --exclude /omarchy/local.env "$src/" "$host:waku-build/src/"
ssh "$host" bash -s <<'R'
set -euo pipefail
cd ~/waku-build
docker build -q -t waku-builder . </dev/null
find src/src -name '*.rs' -print0 | xargs -0 perl square.pl
docker run --rm --name waku-build --cpus 6 --memory 8g -v "$PWD/src:/src" -v waku-cargo:/usr/local/cargo/registry \
  -v waku-cargo-git:/usr/local/cargo/git -v waku-target:/target -e CARGO_TARGET_DIR=/target -w /src waku-builder \
  bash -c "nice cargo build --release --locked -p waku --bin waku -p waku-daemon --bin waku-daemon -j 6 --target aarch64-unknown-linux-gnu \
    && mkdir -p out && for b in waku waku-daemon; do aarch64-linux-gnu-strip -o out/\$b /target/aarch64-unknown-linux-gnu/release/\$b; done \
    && chown -R $(id -u):$(id -g) out" </dev/null
R
mkdir -p "$here/out"
rsync -a "$host:waku-build/src/out/" "$here/out/"
ls -la "$here/out"
