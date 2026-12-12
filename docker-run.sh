#!/usr/bin/env bash
set -euo pipefail

PORT="${PORT:-8008}"
NAME="${NAME:-ivnc}"
IMAGE="${IMAGE:-ghcr.io/xiechengqi/ivnc:latest}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if ! command -v docker >/dev/null 2>&1; then
    echo "docker is required but was not found in PATH" >&2
    exit 1
fi

if [[ ! "${PORT}" =~ ^[0-9]+$ ]] || ((10#${PORT} < 1 || 10#${PORT} > 65535)); then
    echo "PORT must be an integer between 1 and 65535" >&2
    exit 1
fi

if [[ ! "${NAME}" =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]*$ ]]; then
    echo "NAME must be a valid Docker container name" >&2
    exit 1
fi

if [[ -z "${IMAGE}" ]]; then
    echo "IMAGE must not be empty" >&2
    exit 1
fi

if [[ ! -c /dev/net/tun ]]; then
    echo "/dev/net/tun is required for miao global and process proxy modes" >&2
    exit 1
fi

if docker container inspect "${NAME}" >/dev/null 2>&1; then
    echo "container ${NAME} already exists; remove or rename it before continuing" >&2
    exit 1
fi

mkdir -p "${ROOT_DIR}/ivnc-data" "${ROOT_DIR}/miao-data"

# Map virtual nodes only. Do not grant SYS_ADMIN automatically.
CAMERA_ARGS=()
devices=()
if [[ -v IVNC_CAMERA_DEVICES || -v IVNC_CAMERA_DEVICE ]]; then
    IFS=, read -ra devices <<< "${IVNC_CAMERA_DEVICES-${IVNC_CAMERA_DEVICE-}}"
else
    for label in /sys/devices/virtual/video4linux/video*/name; do
        [[ -r "$label" && $(<"$label") == "iVnc Camera" ]] || continue
        node="${label%/name}"
        devices+=("/dev/${node##*/}")
    done
fi
for device in "${devices[@]}"; do
    if [[ "$device" =~ ^/dev/video[0-9]+$ && -c "$device" && ! -L "$device" && -e "/sys/devices/virtual/video4linux/${device##*/}/dev" ]]; then
        CAMERA_ARGS+=(--device "$device")
    else
        echo "Skipping unavailable or non-virtual camera node" >&2
    fi
done
if (( ${#devices[@]} )) || [[ -v IVNC_CAMERA_DEVICES || -v IVNC_CAMERA_DEVICE ]]; then
    CAMERA_ARGS+=(-e "IVNC_CAMERA_DEVICES=$(IFS=,; echo "${devices[*]}")")
fi

exec docker run -itd \
    -p "${PORT}:8008" \
    --cap-add NET_ADMIN \
    --device /dev/net/tun \
    "${CAMERA_ARGS[@]}" \
    -v /etc/hosts:/etc/hosts:ro \
    -v "${ROOT_DIR}/ivnc-data:/root/.ivnc" \
    -v "${ROOT_DIR}/miao-data:/root/.miao" \
    --restart unless-stopped \
    --name "${NAME}" \
    "${IMAGE}" "$@"
