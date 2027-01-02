// Pictures the user adds to a message. They become JPEG files here, because the
// model services read no HEIC or AVIF and the page never needs the original.
const MAX_SIDE = 1600;
export const IMAGE_LIMIT = 4;

const fail = code => Object.assign(Error(code), { code });

async function toJpeg(file) {
    const source = await createImageBitmap(file);
    try {
        const scale = Math.min(1, MAX_SIDE / Math.max(source.width, source.height));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(source.width * scale));
        canvas.height = Math.max(1, Math.round(source.height * scale));
        const context = canvas.getContext('2d');
        // A transparent background would turn black.
        context.fillStyle = '#fff';
        context.fillRect(0, 0, canvas.width, canvas.height);
        context.imageSmoothingQuality = 'high';
        context.drawImage(source, 0, 0, canvas.width, canvas.height);
        return await new Promise((resolve, reject) => canvas.toBlob(blob => blob ? resolve(blob) : reject(Error()), 'image/jpeg', .9));
    } finally {
        source.close();
    }
}

export const imageFiles = transfer => [...transfer?.files || []].filter(file => file.type.startsWith('image/'));

export async function readImage(file) {
    try {
        const blob = await toJpeg(file);
        return { blob, url: URL.createObjectURL(blob) };
    } catch {
        throw fail('image_invalid');
    }
}

export async function uploadImage({ blob }) {
    let response;
    try {
        response = await fetch('/api/agent/images', { method: 'POST', body: blob, signal: AbortSignal.timeout(60000) });
    } catch {
        throw fail('image_upload');
    }
    const body = await response.json().catch(() => null);
    if (!response.ok || !body?.id) throw fail(body?.code || 'image_upload');
    return body.id;
}
