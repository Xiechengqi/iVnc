const SOURCE_FILES = [
    'default.yaml',
    'luna_pinyin.schema.yaml',
    'luna_pinyin.dict.yaml',
    'symbols.yaml',
    'essay.txt',
];
const DICT_VERSION = 'ivnc-rime-luna-2.2.1';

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

    function syncfs(populate) {
        return new Promise((resolve, reject) => {
            module_.FS.syncfs(populate, err => err ? reject(err) : resolve());
        });
    }

    async function fetchBuffer(url) {
        const response = await fetch(url, { credentials: 'same-origin' });
        if (!response.ok) throw new Error(`RIME data ${response.status}`);
        return new Uint8Array(await response.arrayBuffer());
    }

    function readVersion() {
        try { return new TextDecoder().decode(module_.FS.readFile('/rime/build/.version')).trim(); } catch (_) { return null; }
    }

    function writeVersion(version) {
        module_.FS.writeFile('/rime/build/.version', new TextEncoder().encode(version));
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
        let persistent = false;
        try {
            module_.FS.mount(module_.FS.filesystems.IDBFS, {}, '/rime/build');
            await syncfs(true);
            persistent = true;
        } catch (_) {}
        if (readVersion() !== DICT_VERSION) {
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
        writeVersion(DICT_VERSION);
        if (persistent) await syncfs(false);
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
