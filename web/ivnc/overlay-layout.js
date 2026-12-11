const clamp = (value, low, high) => Math.max(low, Math.min(high, value));

function dimension(viewport, ratio, minimum, maximum, margin) {
    const available = Math.max(1, viewport - margin);
    const high = Math.min(maximum, available);
    const low = Math.min(minimum, available);
    return Math.round(clamp(viewport * ratio, low, high));
}

export function usesAdaptiveOverlaySize(width, coarse = false) {
    return !!coarse || width < 1024;
}

export function computeConsoleOverlaySize({ width, height, coarse = false } = {}) {
    width = Math.max(1, Number(width) || 1);
    height = Math.max(1, Number(height) || 1);
    if (!usesAdaptiveOverlaySize(width, coarse)) {
        return {
            width: Math.min(1080, Math.max(360, width - 48)),
            height: Math.min(720, Math.max(300, height - 96)),
            adaptive: false,
        };
    }
    const landscape = width > height;
    const widthRatio = width < 700 ? (landscape ? 0.90 : 0.94) : (landscape ? 0.84 : 0.86);
    const heightRatio = landscape ? 0.78 : 0.74;
    return {
        width: dimension(width, widthRatio, 320, 1080, 16),
        height: dimension(height, heightRatio, 280, 720, 16),
        adaptive: true,
    };
}

export function computeTerminalOverlaySize({ width, height, coarse = false, referenceWidth = 0 } = {}) {
    width = Math.max(1, Number(width) || 1);
    height = Math.max(1, Number(height) || 1);
    referenceWidth = Math.max(1, Number(referenceWidth) || width);
    if (!usesAdaptiveOverlaySize(referenceWidth, coarse)) return { width: 920, height: 560, adaptive: false };
    const landscape = width > height;
    const widthRatio = referenceWidth < 700 ? (landscape ? 0.86 : 0.90) : (landscape ? 0.78 : 0.82);
    const heightRatio = landscape ? 0.66 : 0.58;
    return {
        width: dimension(width, widthRatio, 320, 920, 0),
        height: dimension(height, heightRatio, 240, 560, 0),
        adaptive: true,
    };
}

export function computeOverlaySizes(metrics) {
    return {
        console: computeConsoleOverlaySize(metrics),
        terminal: computeTerminalOverlaySize(metrics),
    };
}
