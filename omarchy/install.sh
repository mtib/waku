#!/usr/bin/env bash
# install.sh             put ./out/* (waku, waku-daemon) into ~/.local/waku.app (restart Waku to see it)
# install.sh --restore   put the stock binaries and self-updating back
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); app=~/.local/waku.app; marker=$app/share/waku/self-update-v1
# The stock binaries live outside any checkout, so a second checkout or a fresh clone
# never mistakes an already patched install for stock.
stock=${XDG_DATA_HOME:-$HOME/.local/share}/waku-omarchy/stock
# Rename over the old file: a running Waku keeps its open copy.
put() { install -m755 "$1" "$app/bin/.$2.new"; mv "$app/bin/.$2.new" "$app/bin/$2"; }
if [ "${1:-}" = --restore ]; then
  for f in "$stock"/*; do b=$(basename "$f"); [ "$b" = self-update-v1 ] || put "$f" "$b"; done
  cp "$stock/self-update-v1" "$marker"; echo "stock Waku restored"; exit
fi
mkdir -p "$stock"
[ -f "$marker" ] && cp "$marker" "$stock/"
for f in "$here"/out/*; do
  b=$(basename "$f")
  # The first install of each binary keeps the stock one it replaces.
  [ -f "$stock/$b" ] || cp "$app/bin/$b" "$stock/$b"
  put "$f" "$b"
done
# Without the marker Waku's updater stays off; it would replace this build with the stock one.
rm -f "$marker"
echo "installed $(ls "$here/out" | tr '\n' ' '); restart Waku"
