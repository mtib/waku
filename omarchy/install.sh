#!/usr/bin/env bash
# install.sh             put ./out/* (waku, waku-daemon) into ~/.local/waku.app (restart Waku to see it)
# install.sh --restore   put the stock binaries and self-updating back
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); app=~/.local/waku.app; marker=$app/share/waku/self-update-v1
# Rename over the old file: a running Waku keeps its open copy.
put() { install -m755 "$1" "$app/bin/.$2.new"; mv "$app/bin/.$2.new" "$app/bin/$2"; }
if [ "${1:-}" = --restore ]; then
  for f in "$here"/stock/*; do b=$(basename "$f"); [ "$b" = self-update-v1 ] || put "$f" "$b"; done
  cp "$here/stock/self-update-v1" "$marker"; echo "stock Waku restored"; exit
fi
mkdir -p "$here/stock"
[ -f "$marker" ] && cp "$marker" "$here/stock/"
for f in "$here"/out/*; do
  b=$(basename "$f")
  # The first install of each binary keeps the stock one it replaces.
  [ -f "$here/stock/$b" ] || cp "$app/bin/$b" "$here/stock/$b"
  put "$f" "$b"
done
# Without the marker Waku's updater stays off; it would replace this build with the stock one.
rm -f "$marker"
echo "installed $(ls "$here/out" | tr '\n' ' '); restart Waku"
