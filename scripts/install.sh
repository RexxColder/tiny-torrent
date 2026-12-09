#!/usr/bin/env bash
# Instala el binario de Tiny Torrent y su entrada de menú para el usuario actual.
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
bin=""

for candidate in "$root/tiny-torrent" "$root/../target/release/tiny-torrent"; do
    if [[ -x "$candidate" ]]; then
        bin="$candidate"
        break
    fi
done

if [[ -z "$bin" ]]; then
    echo "No encontré el binario tiny-torrent." >&2
    echo "Compilalo con: cargo build --release" >&2
    exit 1
fi

dest="${XDG_BIN_HOME:-$HOME/.local/bin}"
install -d "$dest"
install -m 755 "$bin" "$dest/tiny-torrent"

"$dest/tiny-torrent" --install-desktop

echo "Listo: $dest/tiny-torrent"
echo "La entrada del menú quedó apuntando a esa ruta."
