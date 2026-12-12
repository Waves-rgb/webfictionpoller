// Asset build pipeline for wf-ui.
//
//   pnpm build   (from ui/, or `pnpm --dir ui build` from the repo root)
//
// Produces crates/wf-ui/assets/ — the directory embedded by
// crates/wf-ui/src/assets.rs and committed to git so a Rust-only build
// never needs Node:
//
//   app.<hash>.js          runtime bundle: framework-free core (mount, api,
//                          sse, toasts, actions, shortcuts, theme, shell)
//                          plus the vanilla toast-region island — every page
//   demo.<hash>.js         styleguide-only bundle with the Preact + signals
//                          demo islands (optimistic actions, SSE live feed)
//   app.<hash>.css         Tailwind v4 compile of ui/src/app.css (minified)
//   fonts/….<hash>.woff2   self-hosted variable fonts + OFL licences
//   icons/*.svg            lucide icons (ISC) + brand marks
//   sw.js                  service worker (stable name, references assets.json)
//   manifest.webmanifest   PWA manifest
//   offline.html           offline fallback page
//   assets.json            logical name → hashed path map (+ integrity)
//   *.br / *.zst           pre-compressed sidecars for every asset
//
// Everything is content-hashed (sha256, 10 hex chars) except sw.js,
// manifest.webmanifest, offline.html, icons and licences, which keep stable
// names. Builds are deterministic: same inputs, same hashes.

import { build as esbuild } from 'esbuild';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const UI = dirname(fileURLToPath(import.meta.url));
const ROOT = dirname(UI);
const ASSETS = join(ROOT, 'crates', 'wf-ui', 'assets');
const PUBLIC = join(UI, 'public');
const MODULES = join(UI, 'node_modules');

/** lucide icons embedded for server-side rendering (stable file names). */
const ICONS = [
  'inbox', 'library', 'compass', 'refresh-cw', 'settings', 'search', 'book-open', 'book-marked',
  'panels-top-left', 'user', 'sun', 'moon', 'palette', 'check', 'circle-check', 'x', 'circle-x',
  'triangle-alert', 'info', 'chevron-down', 'chevron-left', 'chevron-right', 'chevrons-left',
  'ellipsis', 'download', 'trash-2', 'plus', 'external-link', 'eye', 'undo-2', 'clock', 'star',
  'loader-circle', 'wifi-off', 'cloud-download', 'hard-drive', 'key-round', 'activity', 'list',
  'layout-grid', 'filter', 'arrow-right', 'bookmark', 'log-out', 'menu', 'rss', 'tag', 'history',
  'shield-check', 'feather', 'sparkles', 'file-text', 'images', 'gauge', 'folder-open', 'play','sliders-horizontal',
];

/** Fonts: latin-subset variable woff2 from Fontsource (OFL, mirrors the
 * official rsms/inter and google/fonts releases). */
const FONTS = [
  {
    logical: 'fonts/inter-var-latin.woff2',
    src: join(MODULES, '@fontsource-variable', 'inter', 'files', 'inter-latin-wght-normal.woff2'),
  },
  {
    logical: 'fonts/literata-var-latin.woff2',
    src: join(MODULES, '@fontsource-variable', 'literata', 'files', 'literata-latin-opsz-normal.woff2'),
  },
];

const FONT_LICENCES = [
  { src: join(MODULES, '@fontsource-variable', 'inter', 'LICENSE'), dst: 'fonts/LICENSE-Inter-OFL.txt' },
  { src: join(MODULES, '@fontsource-variable', 'literata', 'LICENSE'), dst: 'fonts/LICENSE-Literata-OFL.txt' },
  { src: join(MODULES, 'lucide-static', 'LICENSE'), dst: 'icons/LICENSE-Lucide-ISC.txt' },
];

const PUBLIC_FILES = ['sw.js', 'manifest.webmanifest', 'offline.html'];
const BRAND_ICONS = ['icon.svg', 'icon-maskable.svg', 'favicon.svg'];

const HASH_LEN = 10;
const COMPRESSIBLE = /\.(js|css|svg|html|json|webmanifest|woff2)$/;

const hashOf = (buf) => createHash('sha256').update(buf).digest('hex').slice(0, HASH_LEN);
const integrityOf = (buf) => `sha384-${createHash('sha384').update(buf).digest('base64')}`;

/** logical name → manifest entry */
const files = new Map();

function record(logical, path, buf, { hashedName = true, integrity = false } = {}) {
  const entry = { path, bytes: buf.length, hash: hashOf(buf) };
  if (hashedName) {
    entry.brotli = `${path}.br`;
    entry.zstd = `${path}.zst`;
  }
  if (integrity) entry.integrity = integrityOf(buf);
  files.set(logical, entry);
}

async function main() {
  if (!existsSync(join(MODULES, 'esbuild'))) {
    console.error('node_modules missing — run `pnpm install --frozen-lockfile` first');
    process.exit(1);
  }

  rmSync(ASSETS, { recursive: true, force: true });
  mkdirSync(join(ASSETS, 'fonts'), { recursive: true });
  mkdirSync(join(ASSETS, 'icons'), { recursive: true });

  // 1. TypeScript bundles (in memory): app.js = framework-free runtime +
  //    toast island; demo.js = styleguide-only Preact demo islands.
  const jsBuffers = await esbuildBundles();

  // 2. Tailwind CSS via the official CLI.
  const cssBuf = tailwindCss();

  // 3. Fonts first: the CSS references them by logical name, replaced below.
  for (const font of FONTS) {
    const buf = readFileSync(font.src);
    const hashed = hashedFilename(font.logical, buf);
    writeFileSync(join(ASSETS, hashed), buf);
    record(font.logical, hashed, buf);
    console.log(`  font    ${font.logical} -> ${hashed} (${buf.length} B)`);
  }
  for (const licence of FONT_LICENCES) {
    if (!existsSync(licence.src)) throw new Error(`licence missing: ${licence.src}`);
    copyFileSync(licence.src, join(ASSETS, licence.dst));
  }

  // Font URL rewrite inside the compiled CSS.
  let cssText = cssBuf.toString('utf8');
  for (const font of FONTS) {
    const logical = `/assets/${font.logical}`;
    const hashed = `/assets/${files.get(font.logical).path}`;
    if (!cssText.includes(logical)) throw new Error(`CSS does not reference ${logical}`);
    cssText = cssText.replaceAll(logical, hashed);
  }
  const cssFinal = Buffer.from(cssText, 'utf8');

  // 4. Icons.
  for (const name of ICONS) {
    const src = join(MODULES, 'lucide-static', 'icons', `${name}.svg`);
    const svg = transformIcon(readFileSync(src, 'utf8'), name);
    const buf = Buffer.from(svg, 'utf8');
    writeFileSync(join(ASSETS, 'icons', `${name}.svg`), buf);
    record(`icons/${name}.svg`, `icons/${name}.svg`, buf, { hashedName: false });
  }
  for (const name of BRAND_ICONS) {
    const buf = readFileSync(join(PUBLIC, 'icons', name));
    writeFileSync(join(ASSETS, 'icons', name), buf);
    record(`icons/${name}`, `icons/${name}`, buf, { hashedName: false });
  }

  // 5. Hashed script bundles.
  for (const [logical, buf] of jsBuffers) {
    const hashed = hashedFilename(logical, buf);
    writeFileSync(join(ASSETS, hashed), buf);
    record(logical, hashed, buf, { integrity: true });
    console.log(`  js      ${hashed} (${buf.length} B)`);
  }

  const cssName = hashedFilename('app.css', cssFinal);
  writeFileSync(join(ASSETS, cssName), cssFinal);
  record('app.css', cssName, cssFinal, { integrity: true });
  console.log(`  css     ${cssName} (${cssFinal.length} B)`);

  // 6. Stable-named public files.
  for (const name of PUBLIC_FILES) {
    const buf = readFileSync(join(PUBLIC, name));
    writeFileSync(join(ASSETS, name), buf);
    record(name, name, buf, { hashedName: false });
    console.log(`  public  ${name} (${buf.length} B)`);
  }

  // 7. Manifest mapping logical → hashed.
  const manifest = {
    version: 1,
    hashAlgorithm: `sha256-${HASH_LEN}hex`,
    files: Object.fromEntries(files),
  };
  const manifestBuf = Buffer.from(`${JSON.stringify(manifest, null, 1)}\n`, 'utf8');
  writeFileSync(join(ASSETS, 'assets.json'), manifestBuf);

  // 8. Pre-compress (brotli -q11, zstd -19) when the CLIs are present; the
  //    server can fall back to on-the-fly compression otherwise.
  compressAll();

  // 9. Summary.
  const total = [...files.values()].reduce((sum, e) => sum + e.bytes, 0);
  console.log(`\n  assets: ${files.size} files, ${fmt(total)} raw -> ${ASSETS}`);
}

/** entry source file → logical bundle name */
const BUNDLE_ENTRIES = [
  { entry: 'src/main.ts', logical: 'app.js' },
  { entry: 'src/main-demo.ts', logical: 'demo.js' },
];

async function esbuildBundles() {
  const result = await esbuild({
    entryPoints: BUNDLE_ENTRIES.map((e) => join(UI, e.entry)),
    absWorkingDir: UI,
    bundle: true,
    minify: true,
    format: 'iife',
    platform: 'browser',
    target: ['es2022'],
    jsx: 'automatic',
    jsxImportSource: 'preact',
    legalComments: 'none',
    write: false,
    outdir: 'out',
    entryNames: '[name]',
    metafile: true,
    logLevel: 'warning',
  });
  if (result.errors.length > 0) process.exit(1);

  // Map esbuild's outputs to our logical names via the metafile; with
  // write:false the outputFile paths are absolute while metafile keys are
  // relative, so match on the file name.
  const byEntry = new Map();
  for (const [outPath, info] of Object.entries(result.metafile.outputs)) {
    if (info.entryPoint === undefined) continue;
    byEntry.set(info.entryPoint, basename(outPath));
  }
  const byName = new Map(result.outputFiles.map((f) => [basename(f.path), f.contents]));
  const bundles = new Map();
  for (const { entry, logical } of BUNDLE_ENTRIES) {
    const outName = byEntry.get(entry);
    if (outName === undefined) throw new Error(`esbuild did not emit ${entry}`);
    const buf = byName.get(outName);
    if (buf === undefined) throw new Error(`missing contents for ${outName}`);
    bundles.set(logical, buf);
  }
  return bundles;
}

function tailwindCss() {
  const bin = join(MODULES, '.bin', 'tailwindcss');
  const out = join(ASSETS, '.app.tmp.css');
  const res = spawnSync(bin, ['-i', join(UI, 'src', 'app.css'), '-o', out, '--minify'], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  if (res.status !== 0 || !existsSync(out)) {
    console.error('tailwind build failed');
    process.exit(1);
  }
  const buf = readFileSync(out);
  rmSync(out);
  return buf;
}

function transformIcon(svg, name) {
  const body = svg
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<svg[^>]*>/, '')
    .replace(/<\/svg>\s*$/, '')
    .trim();
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor"` +
    ` stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="ic" aria-hidden="true"` +
    ` focusable="false" data-icon="${name}">${body}</svg>`
  );
}

function hashedFilename(logical, buf) {
  const ext = logical.slice(logical.lastIndexOf('.'));
  const base = logical.slice(0, logical.length - ext.length).replaceAll('/', '.');
  return `${base}.${hashOf(buf)}${ext}`;
}

function compressAll() {
  const targets = [];
  for (const entry of files.values()) {
    if (COMPRESSIBLE.test(entry.path)) targets.push(entry.path);
  }
  targets.push('assets.json');

  const missing = [which('brotli'), which('zstd')].some((p) => p === null);
  if (missing) {
    console.warn('  compress: brotli/zstd CLI not found — skipping pre-compression (server must handle it)');
  }

  let raw = 0;
  let br = 0;
  let zst = 0;
  for (const rel of targets) {
    const abs = join(ASSETS, rel);
    if (existsSync(`${abs}.br`)) continue;
    if (which('brotli') !== null) {
      spawnSync('brotli', ['-q', '11', '-f', '-o', `${abs}.br`, abs], { stdio: 'ignore' });
      br += sizeOf(`${abs}.br`);
    }
    if (which('zstd') !== null) {
      spawnSync('zstd', ['-q', '-19', '-f', '-o', `${abs}.zst`, abs], { stdio: 'ignore' });
      zst += sizeOf(`${abs}.zst`);
    }
    raw += sizeOf(abs);
  }
  if (br > 0) console.log(`  compress: ${fmt(raw)} raw -> ${fmt(br)} brotli / ${fmt(zst)} zstd`);
}

function sizeOf(p) {
  try {
    return readFileSync(p).length;
  } catch {
    return 0;
  }
}

function which(bin) {
  const res = spawnSync('which', [bin], { encoding: 'utf8' });
  return res.status === 0 ? bin : null;
}

function fmt(n) {
  return n >= 1024 * 1024 ? `${(n / 1024 / 1024).toFixed(2)} MB` : `${(n / 1024).toFixed(1)} KB`;
}

await main();
