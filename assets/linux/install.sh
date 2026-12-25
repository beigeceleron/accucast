#!/bin/sh
# Install accucast for the desktop: the program, its entry in the applications menu and
# its icon, under PREFIX (~/.local: for this user alone).
#
#   ./install.sh                             into ~/.local
#   sudo PREFIX=/usr/local ./install.sh      for every user
#   ./install.sh --uninstall                 take the same files away (the same PREFIX)
#
# Runs from a release's folder or from the source tree (after `cargo build --release`).
# DESTDIR, for making packages, goes before every path written to but in none of them.
set -eu
id=io.github.beigeceleron.accucast
prefix=${PREFIX:-$HOME/.local}
to=${DESTDIR:-}$prefix
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
sizes="16 24 32 48 64 128 256 512"

refresh() {
    # (A package's own scripts do this where it is installed.)
    [ -z "${DESTDIR:-}" ] || return 0
    if command -v update-desktop-database > /dev/null; then update-desktop-database -q "$to/share/applications" || true; fi
    if command -v gtk-update-icon-cache > /dev/null; then gtk-update-icon-cache -qtf "$to/share/icons/hicolor" || true; fi
}

case ${1:-} in
--uninstall)
    rm -f "$to/bin/accucast" "$to/share/applications/$id.desktop"
    for n in $sizes; do rm -f "$to/share/icons/hicolor/${n}x$n/apps/$id.png"; done
    rm -rf "$to/share/doc/accucast"
    refresh
    echo "accucast is gone from $to (your settings are kept)"
    exit ;;
'') ;;
*) echo "usage: [PREFIX=DIR] $0 [--uninstall]" >&2; exit 2 ;;
esac

if [ -f "$here/accucast" ]; then
    program=$here/accucast icons=$here/icons docs=$here
else
    program=$here/../../target/release/accucast icons=$here/../logo/painting docs=$here/../..
fi
[ -f "$program" ] || { echo "no accucast at $program: build it first (cargo build --release -p accucast)" >&2; exit 1; }

install -Dm755 "$program" "$to/bin/accucast"
# The whole path, unless it is where every desktop looks: ~/.local/bin may not be on its PATH.
case $prefix in /usr | /usr/local) exec=accucast ;; *) exec=\"$prefix/bin/accucast\" ;; esac
mkdir -p "$to/share/applications"
while IFS= read -r line; do
    case $line in Exec=*) line="Exec=$exec" ;; esac
    printf '%s\n' "$line"
done < "$here/$id.desktop" > "$to/share/applications/$id.desktop"
chmod 644 "$to/share/applications/$id.desktop"
for n in $sizes; do
    install -Dm644 "$icons/hedgehog-painting-face-$n.png" "$to/share/icons/hicolor/${n}x$n/apps/$id.png"
done
for f in LICENSE NOTICE README.md; do install -Dm644 "$docs/$f" "$to/share/doc/accucast/$f"; done
refresh
echo "accucast is installed in $to"
