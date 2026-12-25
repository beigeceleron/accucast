#!/bin/sh
# Install each package in OUT (packaging/build.sh's) in a clean container of a system it is
# for, run the program there, and take the package off again:
#
#   packaging/test.sh OUT
#
# Uses docker, or podman as DOCKER=podman.
set -eu
out=$(CDPATH= cd -- "$1" && pwd)
# (vk-probe lists the Vulkan devices: a container may have none. These images leave a
# package's documentation out, so that is not looked for.)
check='accucast --help > /dev/null
    accucast vk-probe || true
    test -f /usr/share/applications/io.github.beigeceleron.accucast.desktop
    test -f /usr/share/icons/hicolor/16x16/apps/io.github.beigeceleron.accucast.png'
gone='! test -e /usr/bin/accucast && ! test -e /usr/share/applications/io.github.beigeceleron.accucast.desktop'
on() {
    echo "== $1"
    ${DOCKER:-docker} run --rm --security-opt label=disable -v "$out:/p:ro" "$1" sh -exc "$2
    $check
    $3
    $gone"
}
apt='export DEBIAN_FRONTEND=noninteractive; apt-get update -qq; apt-get install -yqq /p/accucast_*_amd64.deb > /dev/null'
on docker.io/library/ubuntu:24.04 "$apt" 'apt-get remove -yqq accucast'
on docker.io/library/debian:13 "$apt" 'apt-get remove -yqq accucast'
on docker.io/library/fedora:latest 'dnf install -yq /p/accucast-*.x86_64.rpm' 'dnf remove -yq accucast'
on docker.io/library/archlinux:latest 'pacman -Syu --noconfirm > /dev/null; pacman -U --noconfirm /p/accucast-*-x86_64.pkg.tar.zst' 'pacman -R --noconfirm accucast'
echo "every package installs, runs and comes off"
