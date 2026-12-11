let runtimePromise = null;

function runtime(wasmDir) {
    if (!runtimePromise) {
        runtimePromise = import(/* @vite-ignore */ `${(wasmDir || '/rime').replace(/\/$/, '')}/rime-core.js`)
            .then(module => module.createRimeRuntime({ wasmDir: wasmDir || '/rime' }));
    }
    return runtimePromise;
}

self.onmessage = event => {
    const { id, type, ...data } = event.data || {};
    const respond = result => self.postMessage({ id, type: 'result', result });
    const fail = error => self.postMessage({ id, type: 'error', error: String(error?.message || error) });
    (async () => {
        const engine = await runtime(data.wasmDir);
        if (type === 'init') return null;
        if (type === 'input') return engine.processFull(data.text || '');
        if (type === 'syncInput') return engine.syncInput(data.text || '');
        if (type === 'pick') return engine.pick(data.index || 0);
        if (type === 'all') return engine.allCandidates();
        if (type === 'clear') return engine.clearInput();
        if (type === 'destroy') return engine.destroy();
        throw new Error(`unknown pinyin command: ${type}`);
    })().then(respond, fail);
};
