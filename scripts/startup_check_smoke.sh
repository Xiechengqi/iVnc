#!/usr/bin/env bash
# Manual only. Pre-pull the clean amd64 images listed below. Never fetch images
# or packages during the test, and use --version so a server cannot start.
set -euo pipefail
binary=$(realpath "${1:?Usage: scripts/startup_check_smoke.sh <binary>}")
test -x "$binary"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() {
    local image=$1 expected=$2 code=0
    shift 2
    docker run --rm --pull=never --network=none --platform linux/amd64 \
        --mount "type=bind,src=$binary,dst=/ivnc,readonly" --entrypoint /ivnc \
        -e LC_ALL=C "$@" "$image" --version >"$work/out" 2>"$work/err" || code=$?
    if [[ $code != 1 || -s $work/out ]] || ! grep -Fq "$expected" "$work/err" ||
       ! grep -Fq 'Current system:' "$work/err" || grep -Eq 'sudo |error while loading|GLIBC_' "$work/err"; then
        echo "Failed on $image (exit $code, expected $expected)" >&2
        cat "$work/out" "$work/err" >&2
        exit 1
    fi
    if grep -q 'Missing:' "$work/err"; then
        grep -q 'libgstvideo-1.0.so.0' "$work/err"
        grep -q 'libgstreamer-1.0.so.0' "$work/err"
        grep -q 'glibc 2\.' "$work/err"
    else
        grep -q 'Supported systems' "$work/err"
        grep -q 'docker run' "$work/err"
    fi
    echo "OK $image ($expected)"
}

package() {
    local present=no
    if grep -Eq "(^| )$1( |$)" "$work/err"; then present=yes; fi
    if [[ $present != "$2" ]]; then
        echo "Expected $1 present=$2" >&2
        cat "$work/err" >&2
        exit 1
    fi
}

for image in ubuntu:22.04 ubuntu:24.04 ubuntu:26.04 debian:12-slim debian:13-slim; do
    check "$image" 'apt-get update && apt-get install'
    package pulseaudio yes
done
check fedora:latest 'dnf install'
package pulseaudio yes
for image in rockylinux:9 almalinux:9; do
    check "$image" 'dnf install -y epel-release && dnf install'
    package pulseaudio yes
done
check archlinux:latest 'pacman -Syu'
package pulseaudio yes
check opensuse/leap:15.6 'dbus-1 gstreamer-plugin-openh264'
package pulseaudio yes
check opensuse/leap:16.0 'dbus-1-daemon'
package pulseaudio no
package gstreamer-plugin-openh264 no
check opensuse/tumbleweed:latest 'dbus-1-daemon'
package pulseaudio yes
package gstreamer-plugin-openh264 no
check ubuntu:20.04 'Requires glibc 2.34'
check debian:11-slim 'Requires glibc 2.34'
check alpine:latest 'Missing glibc loader'

printf 'ID=mystery\nPRETTY_NAME="Unknown Linux"\n' >"$work/os-release"
mount="type=bind,src=$work/os-release,dst=/etc/os-release,readonly"
check ubuntu:24.04 'Required components' --mount "$mount"
if grep -Eq 'apt-get|pacman|dnf|zypper' "$work/err"; then exit 1; fi
printf 'ID=linuxmint\nID_LIKE="ubuntu debian"\nVERSION_ID=1\n' >"$work/os-release"
check ubuntu:24.04 'apt-get update && apt-get install' --mount "$mount"
printf 'ID=rhel\nVERSION_ID="9.5"\n' >"$work/os-release"
check rockylinux:9 'dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-9.noarch.rpm && dnf install' --mount "$mount"
printf 'ID=rhel\n' >"$work/os-release"
check rockylinux:9 'dnf install -y gstreamer1' --mount "$mount"
if grep -q epel "$work/err"; then exit 1; fi

# Presence of the executable path is enough, even without a running session.
touch "$work/pipewire-pulse"
for image in ubuntu:24.04 fedora:latest rockylinux:9 archlinux:latest opensuse/leap:15.6 opensuse/tumbleweed:latest; do
    check "$image" 'Install with:' --mount "type=bind,src=$work/pipewire-pulse,dst=/usr/bin/pipewire-pulse,readonly"
    package pulseaudio no
    if [[ $image != archlinux:* ]]; then package pulseaudio-utils yes; fi
done
