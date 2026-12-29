import { defineConfig } from 'vite';
import { copyFileSync, cpSync, createReadStream, existsSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import envCompatible from 'vite-plugin-env-compatible';
import { ViteMinifyPlugin } from 'vite-plugin-minify';
import ViteRestart from 'vite-plugin-restart'


function rimeAssets() {
  const root = fileURLToPath(new URL('.', import.meta.url));
  const data = path.join(root, 'node_modules/@zh-keyboard/pinyin/data');
  const types = new Map([
    ['.js', 'text/javascript; charset=utf-8'],
    ['.wasm', 'application/wasm'],
    ['.yaml', 'text/yaml; charset=utf-8'],
    ['.txt', 'text/plain; charset=utf-8'],
  ]);
  const safeFile = (url) => {
    try {
      const pathname = decodeURIComponent(new URL(url, 'http://ivnc.local').pathname);
      if (!pathname.startsWith('/rime/')) return null;
      const relative = pathname.slice('/rime/'.length);
      const localCore = relative === 'rime-core.js' ? path.join(root, 'virtual-keyboard/rime-core.js') : null;
      const precompiledRoot = path.join(root, 'virtual-keyboard/rime-precompiled');
      const localPrecompiled = relative.startsWith('precompiled/') ? path.normalize(path.join(precompiledRoot, relative.slice('precompiled/'.length))) : null;
      const file = localCore || localPrecompiled || path.normalize(path.join(data, relative));
      if (!localCore) {
        const base = localPrecompiled ? precompiledRoot : data;
        const contained = !path.relative(base, file).startsWith('..') && !path.isAbsolute(path.relative(base, file));
        if (!contained) return null;
      }
      if (!existsSync(file) || !statSync(file).isFile()) return null;
      return file;
    } catch (_) { return null; }
  };
  return {
    name: 'ivnc-rime-assets',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        if (!req.url?.startsWith('/rime/')) return next();
        const file = safeFile(req.url);
        if (!file) { res.statusCode = 404; return res.end('Not found'); }
        res.setHeader('Content-Type', types.get(path.extname(file)) || 'application/octet-stream');
        res.setHeader('Cache-Control', 'public, max-age=3600');
        createReadStream(file).pipe(res);
      });
    },
    closeBundle() {
      cpSync(data, path.join(root, 'dist/rime'), { recursive: true });
      copyFileSync(path.join(root, 'virtual-keyboard/rime-core.js'), path.join(root, 'dist/rime/rime-core.js'));
      cpSync(path.join(root, 'virtual-keyboard/rime-precompiled'), path.join(root, 'dist/rime/precompiled'), { recursive: true });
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
