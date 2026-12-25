#!/bin/sh
# Make the .deb, .rpm and Arch packages:
#
#   packaging/build.sh VERSION FOLDER [OUT]
#
# VERSION is a release's tag (v0.7.0), FOLDER what the Linux release's archive holds (the
# program, install.sh, icons), OUT where the packages go (here). Needs nfpm on the PATH.
set -eu
[ $# -ge 2 ] || { echo "usage: $0 VERSION FOLDER [OUT]" >&2; exit 2; }
VERSION=${1#v}
folder=$(CDPATH= cd -- "$2" && pwd) out=$(CDPATH= cd -- "${3:-.}" && pwd)
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(mktemp -d)
trap 'rm -rf "$ROOT"' EXIT
DESTDIR=$ROOT PREFIX=/usr "$folder/install.sh"
# The newest glibc symbol the program must have (not those it does without: weak).
GLIBC=$(objdump -T "$folder/accucast" | awk '$2 != "w"' | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -1)
[ -n "$GLIBC" ]
export VERSION GLIBC
cd "$ROOT"
for p in deb rpm archlinux; do nfpm package --config "$here/nfpm.yaml" --packager $p --target "$out"; done
