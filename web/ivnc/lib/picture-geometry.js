// Shared conversion between client coordinates and the pixels of the stream.
export function pictureGeometry(videoElement, fallbackElement, displayState) {
    const elementRect = (videoElement || fallbackElement)?.getBoundingClientRect();
    if (!elementRect) return null;
    const windowW = elementRect.width;
    const windowH = elementRect.height;
    if (windowW <= 0 || windowH <= 0) return null;

    // Decode dimensions describe the image; negotiated desktop dimensions
    // describe input coordinates (legacy servers use decoded pixels).
    const frameW = (videoElement && videoElement.videoWidth > 0) ? videoElement.videoWidth : 0;
    const frameH = (videoElement && videoElement.videoHeight > 0) ? videoElement.videoHeight : 0;
    if (frameW <= 0 || frameH <= 0) return null;

    // Manual fitting and resize transitions can have letterboxing. Use the
    // rendered frame's box for both mouse and touch, without applying DPR twice.
    const scale = Math.min(windowW / frameW, windowH / frameH);
    const contain = videoElement?.style.objectFit === 'contain';
    const contentW = contain ? frameW * scale : windowW;
    const contentH = contain ? frameH * scale : windowH;
    const desktopW = displayState?.desktop.width || frameW;
    const desktopH = displayState?.desktop.height || frameH;
    const mouseMultiX = desktopW / contentW;
    const mouseMultiY = desktopH / contentH;
    return {
        mouseMultiX, mouseMultiY, mouseOffsetX: (windowW - contentW) / 2, mouseOffsetY: (windowH - contentH) / 2,
        elementClientX: elementRect.left, elementClientY: elementRect.top,
        frameW: desktopW, frameH: desktopH, contentW, contentH,
    };
}

export function normalizedPicturePoint(geometry, x, y) {
    if (!geometry || !Number.isFinite(x) || !Number.isFinite(y)) return null;
    const nx = Math.max(0, Math.min(1, x));
    const ny = Math.max(0, Math.min(1, y));
    return {
        x: geometry.elementClientX + geometry.mouseOffsetX + nx * geometry.contentW,
        y: geometry.elementClientY + geometry.mouseOffsetY + ny * geometry.contentH,
    };
}
