export function createPinyinClient({ wasmDir = '/rime' } = {}) {
    let worker = null;
    let nextId = 0;
    let terminalFailure = null;
    let workerDisabled = false;
    let initPromise = null;
    let mainEngine = null;
    const pending = new Map();

    function rejectPending(error) {
        for (const item of pending.values()) item.reject(error);
        pending.clear();
    }

    function cleanupWorker(error = null) {
        if (error) rejectPending(error);
        worker?.terminate();
        worker = null;
    }

    function createWorker() {
        const instance = new Worker(new URL('./pinyin-worker.js', import.meta.url));
        instance.onmessage = event => {
            const { id, type, result, error } = event.data || {};
            const item = pending.get(id);
            if (!item) return;
            pending.delete(id);
            if (type === 'error') item.reject(new Error(error || 'pinyin engine error'));
            else item.resolve(result);
        };
        instance.onerror = event => {
            workerDisabled = true;
            initPromise = null;
            cleanupWorker(new Error(event.message || 'pinyin worker failed'));
        };
        return instance;
    }

    function rpc(type, data = {}, timeoutMs = 0) {
        const id = ++nextId;
        return new Promise((resolve, reject) => {
            let timer = null;
            const complete = (callback, value) => {
                if (timer) clearTimeout(timer);
                pending.delete(id);
                callback(value);
            };
            pending.set(id, {
                resolve: value => complete(resolve, value),
                reject: error => complete(reject, error),
            });
            if (timeoutMs) {
                timer = setTimeout(() => {
                    pending.get(id)?.reject(new Error('pinyin worker initialization timed out'));
                }, timeoutMs);
            }
            try { worker.postMessage({ id, type, ...data }); }
            catch (error) { pending.get(id)?.reject(error); }
        });
    }


    async function initialize() {
        if (terminalFailure) throw terminalFailure;
        if (initPromise) return initPromise;
        initPromise = (async () => {
            if (!workerDisabled) {
                try {
                    if (!worker) worker = createWorker();
                    await rpc('init', { wasmDir }, 12000);
                    return 'worker';
                } catch (error) {
                    cleanupWorker(error);
                    workerDisabled = true;
                    console.warn('[ivnc] pinyin worker unavailable; using main-thread fallback:', error?.message || error);
                }
            }
            try {
                if (!mainEngine) {
                    const module = await import(/* @vite-ignore */ `${wasmDir.replace(/\/$/, '')}/rime-core.js`);
                    mainEngine = await module.createRimeRuntime({ wasmDir });
                }
                return 'main';
            } catch (error) {
                terminalFailure = error;
                throw error;
            }
        })();
        try { return await initPromise; }
        catch (error) {
            if (!workerDisabled || terminalFailure) initPromise = null;
            throw error;
        }
    }

    function invoke(type, data, mainCall) {
        return initialize().then(backend => {
            if (backend === 'main') return mainCall(mainEngine);
            return rpc(type, data);
        });
    }

    return {
        ready: () => initialize(),
        input(text) { return invoke('input', { text }, engine => engine.processFull(text)); },
        syncInput(text) { return invoke('syncInput', { text }, engine => engine.syncInput(text)); },
        pick(index) { return invoke('pick', { index }, engine => engine.pick(index)); },
        all() { return invoke('all', {}, engine => engine.allCandidates()); },
        clear() {
            if (!worker && !mainEngine && !initPromise) return Promise.resolve();
            return invoke('clear', {}, engine => engine.clearInput()).catch(() => {});
        },
        destroy() {
            cleanupWorker(new Error('pinyin worker destroyed'));
            mainEngine?.destroy?.().catch(() => {});
            mainEngine = null;
            workerDisabled = false;
            terminalFailure = null;
            initPromise = null;
        },
        status() { return terminalFailure ? 'error' : worker || mainEngine ? 'created' : 'idle'; },
    };
}
