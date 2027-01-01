import { defineConfig } from 'vite';
import { copyFileSync, cpSync, createReadStream, existsSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import envCompatible from 'vite-plugin-env-compatible';
import { ViteMinifyPlugin } from 'vite-plugin-minify';
import ViteRestart from 'vite-plugin-restart'


function rimeAssets() {
  const root = fileURLToPath(new URL('.', import.meta.url));
  const data = path.join(root, 'node_modules/@zh-keyboard/pinyin/data');
  const keyboard = path.join(root, 'virtual-keyboard');
  const assets = new Map([
    ['rime-api.js', path.join(data, 'rime-api.js')],
    ['rime-api.wasm', path.join(data, 'rime-api.wasm')],
    ['rime-core.js', path.join(keyboard, 'rime-core.js')],
  ]);
  for (const name of ['default.yaml', 'luna_pinyin.schema.yaml', 'luna_pinyin.table.bin', 'luna_pinyin.prism.bin']) {
    assets.set('precompiled/' + name, path.join(keyboard, 'rime-precompiled', name));
  }
  for (const name of ['README.md', 'NOTICE.android', 'LICENSE-UNICODE', 'LICENSE.pinyin-data']) {
    assets.set(name, path.join(keyboard, 'rime-source', name));
  }
  const types = new Map([
    ['.js', 'text/javascript; charset=utf-8'],
    ['.wasm', 'application/wasm'],
    ['.yaml', 'text/yaml; charset=utf-8'],
    ['.bin', 'application/octet-stream'],
  ]);
  return {
    name: 'ivnc-rime-assets',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        if (!req.url?.startsWith('/rime/')) return next();
        const file = assets.get(req.url.split('?')[0].slice('/rime/'.length));
        if (!file || !existsSync(file)) { res.statusCode = 404; return res.end('Not found'); }
        res.setHeader('Content-Type', types.get(path.extname(file)) || 'text/plain; charset=utf-8');
        res.setHeader('Cache-Control', 'public, max-age=3600');
        createReadStream(file).pipe(res);
      });
    },
    closeBundle() {
      const dest = path.join(root, 'dist/rime');
      mkdirSync(path.join(dest, 'precompiled'), { recursive: true });
      for (const [name, file] of assets) copyFileSync(file, path.join(dest, name));
    },
  };
}

export default defineConfig({
  base: '',
  server: {
    host: '0.0.0.0',
    allowedHosts: true,
  },
  // A page can start the keyboard long after a server update. Like the
  // Rime modules it imports, keep the lazy worker at a revalidated URL.
  worker: { rollupOptions: { output: { entryFileNames: 'rime/[name].js' } } },
  plugins: [
    rimeAssets(),
    // The proxy panel and older callers use fixed entry URLs. Re-export
    // the canonical module so it still runs just once per document.
    { name: 'ivnc-entry-aliases', generateBundle(_, bundle) {
      for (const chunk of Object.values(bundle)) {
        if (chunk.type !== 'chunk' || !chunk.isEntry) continue;
        this.emitFile({ type: 'asset', fileName: chunk.name + '.js',
          source: `export * from "./${chunk.fileName}";\n` });
      }
    } },
    { name: 'ivnc-public-shell', closeBundle() {
      const root = fileURLToPath(new URL('.', import.meta.url));
      copyFileSync(root + 'sw.js', root + 'dist/sw.js');
      copyFileSync(root + 'manifest.json', root + 'dist/manifest.json');
      cpSync(root + 'icons', root + 'dist/icons', { recursive: true });
    } },
    envCompatible(),
    ViteMinifyPlugin(),
    ViteRestart({restart: ['ivnc-core.js', 'lib/**','ivnc-version.txt']}),
  ],
  build: {
    target: 'chrome94',
    rollupOptions: {
      preserveEntrySignatures: 'exports-only',
      input: {
        main: './index.html',
        ai: './ai.html',
        console: './console.html',
        settings: './settings.html',
        'ivnc-core': './ivnc-core.js',
        login: './login.html',
        'auth-client': './auth-client.js',
      },
      output: {
        entryFileNames: '[name]-[hash].js',
      }
    }
  },
})
