let link = document.querySelector('link[rel="icon"]');
let title = document.title, icon = link?.getAttribute('href') || '/icons/icon.svg';
let prefix = '', dot, loading;

function writeIcon(href) {
    if (!link) {
        link = document.createElement('link');
        link.rel = 'icon';
        document.head.append(link);
    }
    link.href = href;
}

function updateIcon() {
    // A status update or focus change may overtake the image load.
    if (loading) loading.onload = loading.onerror = null;
    if (!dot) return writeIcon(icon);
    const image = loading = new Image();
    image.onerror = () => writeIcon(icon);
    image.onload = () => {
        try {
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 64;
            const ctx = canvas.getContext('2d');
            ctx.drawImage(image, 0, 0, 64, 64);
            ctx.beginPath();
            ctx.arc(47, 47, 14, 0, Math.PI * 2);
            ctx.fillStyle = dot;
            ctx.fill();
            ctx.lineWidth = 5;
            ctx.strokeStyle = '#111827';
            ctx.stroke();
            writeIcon(canvas.toDataURL());
        } catch { writeIcon(icon); }
    };
    image.src = icon;
}

export function setPageStatus(nextTitle, nextIcon = icon) {
    title = nextTitle;
    document.title = prefix + title;
    if (nextIcon === icon) return;
    icon = nextIcon;
    updateIcon();
}

export function setPageMark(label, done = false) {
    prefix = label ? (done ? '✓ ' : '● ') + label + ' - ' : '';
    document.title = prefix + title;
    const color = label && (done ? '#22c55e' : '#fbbf24');
    if (dot === color) return;
    dot = color;
    updateIcon();
}
