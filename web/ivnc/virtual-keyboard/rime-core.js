const SOURCE_FILES = [
    'default.yaml',
    'luna_pinyin.schema.yaml',
    'luna_pinyin.dict.yaml',
    'symbols.yaml',
    'essay.txt',
];
const PRECOMPILED_FILES = [
    'default.yaml',
    'luna_pinyin.schema.yaml',
    'luna_pinyin.table.bin',
    'luna_pinyin.prism.bin',
];

export async function createRimeRuntime({ wasmDir = '/rime' } = {}) {
    let module_ = null;
    let loaded = false;
    let destroyed = false;
    let previousInput = '';
    let mutex = Promise.resolve();

    function enqueue(fn) {
        const run = mutex.then(fn, fn);
        mutex = run.catch(() => {});
        return run;
    }

    async function fetchBuffer(url) {
        const response = await fetch(url, { credentials: 'same-origin' });
        if (!response.ok) throw new Error(`RIME data ${response.status}`);
        return new Uint8Array(await response.arrayBuffer());
    }

    async function initialize() {
        const base = wasmDir.replace(/\/$/, '');
        const createRimeModule = (await import(/* @vite-ignore */ `${base}/rime-api.js`)).default;
        module_ = await createRimeModule({
            locateFile: file => `${base}/${file}`,
        });
        for (const dir of ['/rime', '/rime/build', '/rime_user']) {
            try { module_.FS.mkdir(dir); } catch (_) {}
        }
        let precompiled = false;
        try {
            const buffers = {};
            await Promise.all(PRECOMPILED_FILES.map(async file => {
                buffers[file] = await fetchBuffer(`${base}/precompiled/${file}`);
            }));
            for (const [file, data] of Object.entries(buffers)) module_.FS.writeFile(`/rime/build/${file}`, data);
            precompiled = true;
        } catch (_) {}
        if (!precompiled) {
            const buffers = {};
            await Promise.all(SOURCE_FILES.map(async file => {
                buffers[file] = await fetchBuffer(`${base}/source/${file}`);
            }));
            for (const [file, data] of Object.entries(buffers)) module_.FS.writeFile(`/rime/${file}`, data);
            const compiled = module_.ccall('rime_wasm_precompile', 'number', [], []);
            if (compiled !== 0) throw new Error(`rime precompile failed: ${compiled}`);
        }
        const initialized = module_.ccall('rime_wasm_init', 'number', [], []);
        if (initialized !== 0) throw new Error(`rime init failed: ${initialized}`);
        loaded = true;
    }

    function check() {
        if (destroyed) throw new Error('pinyin engine destroyed');
        if (!loaded) throw new Error('pinyin engine not loaded');
    }

    function callJson(fn, argTypes = [], args = []) {
        check();
        const json = module_.ccall(fn, 'string', argTypes, args);
        return JSON.parse(json);
    }

    await initialize();

    return {
        processFull(fullPinyin) {
            return enqueue(async () => {
                check();
                if (!fullPinyin) {
                    module_.ccall('rime_wasm_clear_input', null, [], []);
                    previousInput = '';
                    return null;
                }
                let state;
                if (fullPinyin.startsWith(previousInput) && previousInput) {
                    state = callJson('rime_wasm_process_input', ['string'], [fullPinyin.slice(previousInput.length)]);
                } else {
                    module_.ccall('rime_wasm_clear_input', null, [], []);
                    state = callJson('rime_wasm_process_input', ['string'], [fullPinyin]);
                }
                previousInput = fullPinyin;
                return state;
            });
        },
        pick(index) {
            return enqueue(async () => callJson('rime_wasm_pick_candidate', ['number'], [index]));
        },
        allCandidates() {
            return enqueue(async () => callJson('rime_wasm_get_all_candidates'));
        },
        clearInput() {
            return enqueue(async () => {
                if (!destroyed && loaded) module_.ccall('rime_wasm_clear_input', null, [], []);
                previousInput = '';
            });
        },
        syncInput(text) {
            return enqueue(async () => {
                if (!destroyed && loaded) module_.ccall('rime_wasm_clear_input', null, [], []);
                previousInput = '';
                if (!text) return null;
                const state = callJson('rime_wasm_process_input', ['string'], [text]);
                previousInput = text;
                return state;
            });
        },
        destroy() {
            return enqueue(async () => {
                if (destroyed) return;
                destroyed = true;
                loaded = false;
                previousInput = '';
                if (module_) module_.ccall('rime_wasm_destroy', null, [], []);
            });
        },
    };
}
