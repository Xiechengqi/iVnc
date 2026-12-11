import { createRequire } from 'node:module';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const require = createRequire(new URL('../web/ivnc/package.json', import.meta.url));
const { createServer } = require('vite'), { chromium } = require('playwright');
const root = fileURLToPath(new URL('../web/ivnc/', import.meta.url));
const data = path.join(root, 'node_modules/@zh-keyboard/pinyin/data');
const output = path.join(root, 'virtual-keyboard/rime-precompiled');
const sourceFiles = ['default.yaml', 'luna_pinyin.schema.yaml', 'luna_pinyin.dict.yaml', 'symbols.yaml', 'essay.txt'];
const artifactFiles = ['default.yaml', 'luna_pinyin.schema.yaml', 'luna_pinyin.table.bin', 'luna_pinyin.prism.bin'];

const server = await createServer({
    configFile: false, root, logLevel: 'error', server: { host: '127.0.0.1', port: 0 },
    plugins: [{
        name: 'rime-precompile-generator',
        configureServer(instance) {
            instance.middlewares.use((req, res, next) => {
                if (req.url.startsWith('/__generate')) {
                    res.setHeader('Content-Type', 'text/html'); return res.end('<!doctype html>generate');
                }
                if (!req.url.startsWith('/rime/')) return next();
                const name = decodeURIComponent(new URL(req.url, 'http://local').pathname).slice(6);
                const file = path.normalize(path.join(data, name));
                if (path.relative(data, file).startsWith('..') || !existsSync(file) || !statSync(file).isFile()) {
                    res.statusCode = 404; return res.end('not found');
                }
                res.setHeader('Content-Type', file.endsWith('.wasm') ? 'application/wasm' : file.endsWith('.js') ? 'text/javascript' : 'text/plain');
                createReadStream(file).pipe(res);
            });
        },
    }],
});
await server.listen();
let browser;
try {
    browser = await chromium.launch({ headless: true, ...(process.env.CHROME_BIN ? { executablePath: process.env.CHROME_BIN } : {}) });
    const page = await browser.newPage();
    mkdirSync(output, { recursive: true });
    await page.exposeFunction('writeArtifact', async (name, bytes) => {
        if (!artifactFiles.includes(name)) throw new Error(`unexpected artifact ${name}`);
        writeFileSync(path.join(output, name), Buffer.from(bytes));
    });
    await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/__generate`);
    const result = await page.evaluate(async ({ sourceFiles, artifactFiles }) => {
        const create = (await import('/rime/rime-api.js')).default;
        const module_ = await create({ locateFile: file => `/rime/${file}` });
        for (const dir of ['/rime', '/rime/build', '/rime_user']) {
            try { module_.FS.mkdir(dir); } catch (_) {}
        }
        for (const file of sourceFiles) {
            const response = await fetch(`/rime/source/${file}`);
            if (!response.ok) return { error: `${file}: ${response.status}` };
            module_.FS.writeFile(`/rime/${file}`, new Uint8Array(await response.arrayBuffer()));
        }
        const compiled = module_.ccall('rime_wasm_precompile', 'number', [], []);
        if (compiled !== 0) return { error: `rime_wasm_precompile=${compiled}` };
        const written = [];
        for (const file of artifactFiles) {
            try {
                const bytes = Array.from(module_.FS.readFile(`/rime/build/${file}`));
                await writeArtifact(file, bytes);
                written.push({ file, size: bytes.length });
            } catch (error) { return { error: `${file}: ${error.message || error}` }; }
        }
        return { written };
    }, { sourceFiles, artifactFiles });
    if (result.error) throw new Error(result.error);
    for (const file of artifactFiles) {
        const bytes = readFileSync(path.join(output, file));
        console.log(`${file} ${bytes.length} bytes sha256=${createHash('sha256').update(bytes).digest('hex')}`);
    }
} finally {
    await browser?.close().catch(() => {});
    await server.close().catch(() => {});
}
