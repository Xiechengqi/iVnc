export function createPinyinClient({ wasmDir = '/rime' } = {}) {
    let worker = null;
    let nextId = 0;
    let failed = null;
    const pending = new Map();

    function ensure() {
        if (failed) return Promise.reject(failed);
        if (!worker) {
            try {
                worker = new Worker(new URL('./pinyin-worker.js', import.meta.url), { type: 'module' });
                worker.onmessage = event => {
                    const { id, type, result, error } = event.data || {};
                    const item = pending.get(id);
                    if (!item) return;
                    pending.delete(id);
                    if (type === 'error') item.reject(new Error(error || 'pinyin engine error'));
                    else item.resolve(result);
                };
                worker.onerror = event => {
                    const error = new Error(event.message || 'pinyin worker failed');
                    failed = error;
                    for (const item of pending.values()) item.reject(error);
                    pending.clear();
                };
            } catch (error) {
                failed = error;
                return Promise.reject(error);
            }
        }
        return call('init', { wasmDir });
    }

    function call(type, data = {}) {
        if (failed) return Promise.reject(failed);
        const id = ++nextId;
        return new Promise((resolve, reject) => {
            pending.set(id, { resolve, reject });
            try { worker.postMessage({ id, type, ...data }); }
            catch (error) { pending.delete(id); reject(error); }
        });
    }

    return {
        ready: () => ensure(),
        input(text) { return ensure().then(() => call('input', { text })); },
        syncInput(text) { return ensure().then(() => call('syncInput', { text })); },
        pick(index) { return ensure().then(() => call('pick', { index })); },
        all() { return ensure().then(() => call('all')); },
        clear() { return worker && !failed ? call('clear') : Promise.resolve(); },
        destroy() {
            const current = worker;
            worker = null;
            for (const item of pending.values()) item.reject(new Error('pinyin worker destroyed'));
            pending.clear();
            current?.terminate();
        },
        status() { return failed ? 'error' : worker ? 'created' : 'idle'; },
    };
}
