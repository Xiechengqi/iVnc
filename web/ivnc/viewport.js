import { createPinchZoom } from './pinch-zoom.js';

// Legacy original-size preferences now select a complete, stretched picture.
export function normalizeDisplayMode(value) {
    if (value === 'native') return 'fill';
    return value === 'fit' || value === 'fill' ? value : null;
}

// One work area for the desktop, input surface and embedded application views.
export function createViewport({ root, container, video, overlay, toolbar, sidebar, isPinned, isToolbarReserved = isPinned, embedded, cancelTouch, onChange }) {
    const zoom = createPinchZoom({ root, container, overlay, cancelTouch, layout });
    // Only the top-level visual viewport shrinks for the system keyboard.
    const visualWindow = embedded ? window.frameElement?.ownerDocument.defaultView : window;
    let disposed = false, frame = 0, mode = 'fit', previousSize = '', pixelRatioQuery;
    let occlusion = { top: 0, inset: 0, left: 0, right: 0 };
    let caretRect = null, caretDesktop = null, caretActive = false, appliedShift = 0, virtualOverlayElement = null;
    const set = (element, property, value) => {
        if (element.style[property] !== value) element.style[property] = value;
    };

    function layout() {
        if (disposed || !container.isConnected) return;
        const fullscreen = document.fullscreenElement;
        const active = !embedded || window.__ivncViewActive !== false;
        const visual = visualWindow?.visualViewport;
        const unzoomed = visual && Math.abs(visual.scale - 1) < 0.01;
        if (unzoomed) {
            occlusion.inset = Math.max(0, visualWindow.innerHeight - visual.height - visual.offsetTop);
            // Frames inherit the work area. Only the covered bottom edge is
            // needed to lift a field in the frame's own zoomed picture.
            if (!embedded) {
                occlusion.top = Math.max(0, visual.offsetTop);
                occlusion.left = Math.max(0, visual.offsetLeft || 0);
                occlusion.right = Math.max(0, window.innerWidth - (visual.width || window.innerWidth) - (visual.offsetLeft || 0));
            }
        } else if (!visual) {
            occlusion = { top: 0, inset: 0, left: 0, right: 0 };
        }
        // Pinch zoom alone cannot identify keyboard occlusion. Keep only the
        // known occluded edges, not a cached work-area height: the layout
        // viewport can still resize while zoomed, moving the fixed toolbar.
        const top = Math.min(occlusion.top, window.innerHeight);
        const inset = Math.min(occlusion.inset, window.innerHeight - top);
        const height = window.innerHeight - top;
        const visibleLeft = Math.min(occlusion.left, window.innerWidth);
        const right = Math.min(occlusion.right, window.innerWidth - visibleLeft);
        const visibleWidth = window.innerWidth - visibleLeft - right;
        root.style.setProperty('--ivnc-visible-height', `${height}px`);
        root.style.setProperty('--ivnc-visible-top', `${top}px`);
        root.style.setProperty('--ivnc-visible-left', `${visibleLeft}px`);
        toolbar.style.setProperty('--ivnc-keyboard-inset', `${inset}px`);
        toolbar.style.setProperty('--ivnc-visible-width', `${visibleWidth}px`);
        toolbar.style.setProperty('--ivnc-visible-left', `${visibleLeft}px`);
        const reservesToolbar = !embedded && isToolbarReserved() && toolbar.isConnected
            && (!fullscreen || fullscreen.contains(toolbar));
        const reserved = reservesToolbar ? Math.min(height, toolbar.getBoundingClientRect().height) : 0;
        root.style.setProperty('--ivnc-toolbar-height', `${reserved}px`);
        let column = 0;
        if (sidebar && !sidebar.hidden && !embedded && (!fullscreen || fullscreen.contains(sidebar))) {
            const sheet = visibleWidth < 900;
            column = sheet ? 0 : 380;
            const visibleHeight = height - inset;
            const available = Math.max(0, visibleHeight - reserved);
            const panelHeight = sheet ? Math.min(available, visibleHeight * .7) : available;
            sidebar.toggleAttribute('data-sheet', sheet);
            set(sidebar, 'left', `${visibleLeft + (sheet ? 0 : visibleWidth - column)}px`);
            set(sidebar, 'top', `${top + available - panelHeight}px`);
            set(sidebar, 'width', `${column || visibleWidth}px`);
            set(sidebar, 'height', `${panelHeight}px`);
        }
        if (sidebar) document.documentElement.style.setProperty('--ivnc-sidebar-width', `${column}px`);
        root.style.setProperty('--ivnc-visible-width', `${visibleWidth - column}px`);
        const width = container.clientWidth, areaHeight = container.clientHeight;
        let virtualInset = 0;
        if (virtualOverlayElement?.isConnected && !virtualOverlayElement.hidden) {
            const keybox = virtualOverlayElement.getBoundingClientRect();
            const box = video.getBoundingClientRect();
            const areaBox = container.getBoundingClientRect();
            const baseVideoTop = box.top + appliedShift, baseVideoBottom = box.bottom + appliedShift;
            const overlap = Math.max(0, Math.min(baseVideoBottom, keybox.bottom) - Math.max(baseVideoTop, keybox.top));
            if (overlap > 0) {
                const relativeTop = keybox.top - (areaBox.top + appliedShift);
                virtualInset = Math.max(0, Math.min(areaHeight, areaHeight - relativeTop));
            }
        }
        const effectiveInset = Math.max(inset, virtualInset);
        const frameWidth = video.videoWidth || Math.max(1, width), frameHeight = video.videoHeight || Math.max(1, areaHeight);
        const magnification = zoom.display(active);
        const scale = Math.min(width / frameWidth, areaHeight / frameHeight) * magnification;
        const sourceWidth = frameWidth * scale, sourceHeight = frameHeight * scale;
        const videoWidth = mode === 'fit' ? sourceWidth : width * magnification;
        const videoHeight = mode === 'fit' ? sourceHeight : areaHeight * magnification;
        const left = origin(width, videoWidth, zoom.x), videoTop = origin(areaHeight, videoHeight, zoom.y);
        const shift = active ? caretShift(videoTop, videoHeight, areaHeight, effectiveInset, reserved) : 0;
        if (shift !== appliedShift) {
            set(container, 'transition', window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'none' : 'transform .18s ease');
            appliedShift = shift;
        }
        for (const element of [video, overlay]) {
            set(element, 'left', `${left}px`); set(element, 'top', `${videoTop}px`);
        }
        set(overlay, 'width', `${videoWidth}px`); set(overlay, 'height', `${videoHeight}px`);
        set(video, 'width', `${sourceWidth}px`); set(video, 'height', `${sourceHeight}px`);
        set(video, 'objectFit', mode === 'fill' ? 'fill' : 'contain');
        // Safari's native MediaStream layer can preserve the source aspect
        // despite object-fit:fill, cropping a wide stream on a portrait iPad.
        // Keep the media box proportional, then stretch the whole layer. Its
        // bounding rect still matches the overlay, including input/caret math.
        if (mode === 'fill' && sourceWidth > 0 && sourceHeight > 0) {
            set(video, 'transformOrigin', '0 0');
            set(video, 'transform', `scale(${videoWidth / sourceWidth}, ${videoHeight / sourceHeight})`);
        } else {
            set(video, 'transform', 'none');
            set(video, 'transformOrigin', '');
        }
        container.style.transform = shift ? `translateY(${-shift}px)` : 'none';
        container.scrollLeft = container.scrollTop = 0;
        const size = `${width}x${areaHeight}@${window.devicePixelRatio}/${frameWidth}x${frameHeight}/${mode}`;
        const changed = size !== previousSize;
        previousSize = size;
        onChange({ width, height: areaHeight, changed });
    }
    function origin(area, size, center) {
        return size <= area ? (area - size) / 2 : Math.max(area - size, Math.min(0, area / 2 - center * size));
    }
    function caretShift(originY, boxHeight, areaHeight, inset, reserved) {
        if (!caretActive || inset < 80 || !caretRect || !caretDesktop) return 0;
        const bottom = originY + ((caretRect[1] + caretRect[3]) / caretDesktop.height) * boxHeight;
        const limit = areaHeight - inset - reserved - 8;
        return Math.max(0, Math.min(Math.max(0, areaHeight - 48), bottom - limit));
    }
    function schedule() {
        if (!disposed && !frame) frame = requestAnimationFrame(() => { frame = 0; layout(); });
    }
    function watchPixelRatio() {
        pixelRatioQuery?.removeEventListener('change', pixelRatioChanged);
        pixelRatioQuery = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
        pixelRatioQuery.addEventListener('change', pixelRatioChanged);
    }
    function pixelRatioChanged() { watchPixelRatio(); schedule(); }
    const observer = new ResizeObserver(schedule);
    observer.observe(container); observer.observe(toolbar);
    video.addEventListener('resize', schedule);
    video.addEventListener('loadedmetadata', schedule);
    window.addEventListener('resize', schedule);
    // Preview and active frames can have exactly the same dimensions.
    if (embedded) {
        overlay.addEventListener('ivnc-view-active', layout);
        window.addEventListener('pagehide', unwatchVisual);
    }
    const observed = visualWindow?.visualViewport;
    const visualChanged = () => { if (!embedded || caretActive) schedule(); };
    observed?.addEventListener('resize', visualChanged);
    observed?.addEventListener('scroll', visualChanged);
    function unwatchVisual(event) {
        if (event?.persisted) return;
        observed?.removeEventListener('resize', visualChanged);
        observed?.removeEventListener('scroll', visualChanged);
        window.removeEventListener('pagehide', unwatchVisual);
    }
    document.addEventListener('fullscreenchange', schedule);
    container.addEventListener('scroll', schedule, { passive: true });
    watchPixelRatio();
    layout();
    return {
        setSidebar(element) { sidebar = element; schedule(); },
        layout,
        caret(rect, desktop, active = false) {
            caretRect = Array.isArray(rect) && rect.length >= 4 ? rect : null;
            caretDesktop = desktop?.width > 0 && desktop?.height > 0 ? desktop : null;
            caretActive = !!active;
            schedule();
        },
        virtualOverlay(element = null) {
            virtualOverlayElement = element?.isConnected ? element : null;
            schedule();
        },
        mode(value) {
            const next = normalizeDisplayMode(value) || 'fit';
            if (mode !== next) {
                mode = next;
                container.scrollLeft = container.scrollTop = 0;
            }
            layout();
        },
        automatic() { this.mode('fit'); },
        manual(width, height, fit) { this.mode(fit ? 'fit' : 'fill'); },
        destroy() {
            disposed = true; cancelAnimationFrame(frame); observer.disconnect();
            zoom.destroy();
            video.removeEventListener('resize', schedule);
            video.removeEventListener('loadedmetadata', schedule);
            window.removeEventListener('resize', schedule);
            overlay.removeEventListener('ivnc-view-active', layout);
            unwatchVisual();
            document.removeEventListener('fullscreenchange', schedule);
            container.removeEventListener('scroll', schedule);
            pixelRatioQuery.removeEventListener('change', pixelRatioChanged);
            root.style.removeProperty('--ivnc-toolbar-height');
            root.style.removeProperty('--ivnc-visible-height');
            root.style.removeProperty('--ivnc-visible-top');
            root.style.removeProperty('--ivnc-visible-width');
            root.style.removeProperty('--ivnc-visible-left');
            toolbar.style.removeProperty('--ivnc-keyboard-inset');
            if (sidebar) document.documentElement.style.removeProperty('--ivnc-sidebar-width');
            toolbar.style.removeProperty('--ivnc-visible-width');
            toolbar.style.removeProperty('--ivnc-visible-left');
        },
    };
}
