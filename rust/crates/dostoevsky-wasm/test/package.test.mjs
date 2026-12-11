// The npm package of the module: laid out by scripts/wasm_package_staged.py, packed by npm, installed from the
// tarball into an empty directory with no network, and used from there. Nothing here publishes anything or asks
// a registry.
//
// DOSTOEVSKY_WASM_PACKAGE_MODULE names the built module (make wasm-package-test builds it). Without it, or
// without npm, the tests that need them are skipped, unless DOSTOEVSKY_WASM_PACKAGE_REQUIRED is set, which make
// sets: then a missing one is a failure.

import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const PACKAGE = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const ROOT = path.join(PACKAGE, '..', '..', '..');
const STAGE = path.join(ROOT, 'scripts', 'wasm_package_staged.py');
const MODULE = process.env.DOSTOEVSKY_WASM_PACKAGE_MODULE || '';
const NPM = process.env.NPM || 'npm';
const REQUIRED = Boolean(process.env.DOSTOEVSKY_WASM_PACKAGE_REQUIRED);
const LIMIT = 120000;
const FILES = ['LICENSE', 'README.md', 'dostoevsky_wasm.wasm', 'index.d.mts', 'index.mjs', 'node.d.mts', 'node.mjs', 'package.json'];

const manifest = JSON.parse(fs.readFileSync(path.join(PACKAGE, 'package.json'), 'utf8'));

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-wasm-package-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// An environment for npm and for the programs that use the installed package: no module named from outside,
// npm's cache and configuration inside the scratch directory, and no network.
function environment(dir) {
  const env = { ...process.env };
  for (const name of Object.keys(env)) {
    if (/^(npm_|DOSTOEVSKY_)/i.test(name)) {
      delete env[name];
    }
  }
  return {
    ...env,
    HOME: dir,
    npm_config_cache: path.join(dir, 'npm-cache'),
    npm_config_userconfig: path.join(dir, 'npmrc'),
    npm_config_globalconfig: path.join(dir, 'npmrc-global'),
    npm_config_offline: 'true',
    npm_config_audit: 'false',
    npm_config_fund: 'false',
    npm_config_update_notifier: 'false',
    npm_config_ignore_scripts: 'true',
  };
}

function missing() {
  if (!MODULE) {
    return 'DOSTOEVSKY_WASM_PACKAGE_MODULE names no built module';
  }
  if (!fs.existsSync(MODULE)) {
    return `${MODULE} is not there`;
  }
  if (spawnSync(NPM, ['--version'], { encoding: 'utf8', timeout: LIMIT }).status !== 0) {
    return `${NPM} is not there`;
  }
  return false;
}

const why = missing();
if (why && REQUIRED) {
  test('the package can be packed and installed here', () => {
    assert.fail(`the package's tests were required and cannot run: ${why}`);
  });
}
const skip = why && !REQUIRED ? why : false;
const noModule = !MODULE || !fs.existsSync(MODULE) ? 'no built module' : false;

function stage(env, ...args) {
  return spawnSync('python3', [STAGE, ...args], { env: { ...env, PYTHONDONTWRITEBYTECODE: '1' }, encoding: 'utf8', timeout: LIMIT });
}

// The package laid out, packed and installed: { app, env, installed, files }.
function installed(t) {
  const dir = scratch(t);
  const env = environment(dir);
  const staged = path.join(dir, 'stage');
  const laid = stage(env, '--into', staged, '--module', MODULE);
  assert.equal(laid.status, 0, laid.stderr);
  const out = path.join(dir, 'out');
  fs.mkdirSync(out);
  const packed = JSON.parse(
    execFileSync(NPM, ['pack', '--json', '--pack-destination', out], { cwd: staged, env, encoding: 'utf8', timeout: LIMIT }),
  );
  assert.equal(packed.length, 1);
  const app = path.join(dir, 'app');
  fs.mkdirSync(app);
  fs.writeFileSync(path.join(app, 'package.json'), JSON.stringify({ name: 'app', version: '0.0.0', private: true }));
  execFileSync(NPM, ['install', '--no-save', path.join(out, packed[0].filename)], { cwd: app, env, encoding: 'utf8', timeout: LIMIT });
  return {
    app,
    env,
    installed: path.join(app, 'node_modules', manifest.name),
    files: packed[0].files.map((f) => f.path).sort(),
  };
}

test('the manifest: the version of the repository, nothing to depend on, nothing to run, not yet to be published', () => {
  assert.equal(manifest.version, fs.readFileSync(path.join(ROOT, 'VERSION'), 'utf8').trim());
  assert.equal(manifest.private, true);
  for (const kind of ['dependencies', 'optionalDependencies', 'peerDependencies', 'bundleDependencies', 'scripts']) {
    assert.equal(manifest[kind], undefined, `package.json has ${kind}`);
  }
  assert.deepEqual([...manifest.files, 'package.json'].sort(), FILES);
  assert.equal(
    fs.readFileSync(path.join(PACKAGE, 'LICENSE'), 'utf8'),
    fs.readFileSync(path.join(ROOT, 'LICENSE'), 'utf8'),
    'the package carries the license of the repository',
  );
});

test('the tarball holds the wrapper, the module and nothing else', { skip }, (t) => {
  const { files, installed: dir } = installed(t);
  assert.deepEqual(files, FILES);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'dostoevsky_wasm.wasm')), fs.readFileSync(MODULE));
  assert.deepEqual(fs.readFileSync(path.join(dir, 'index.mjs')), fs.readFileSync(path.join(PACKAGE, 'index.mjs')));
  assert.equal(fs.existsSync(path.join(dir, 'node_modules')), false);
});

test('a program uses the installed package by its name, with the module the package carries', { skip }, (t) => {
  const { app, env } = installed(t);
  const name = JSON.stringify(manifest.name);
  fs.writeFileSync(
    path.join(app, 'use.mjs'),
    [
      `import { open, modulePath } from ${JSON.stringify(`${manifest.name}/node`)};`,
      `import { Codec, instantiate, load } from ${name};`,
      "import { readFileSync } from 'node:fs';",
      "import { createRequire } from 'node:module';",
      'const codec = open();',
      "const frame = codec.frameAppend(6, new TextEncoder().encode('w'));",
      'const read = codec.frameRead(frame);',
      // The module's file is reachable by the package's name too, for a bundler or a fetch.
      `const byName = createRequire(import.meta.url).resolve(${JSON.stringify(`${manifest.name}/dostoevsky_wasm.wasm`)});`,
      'const again = await load(readFileSync(byName));',
      'console.log(JSON.stringify({',
      '  codec: codec instanceof Codec,',
      "  frame: Buffer.from(frame).toString('hex'),",
      '  read: [read.verdict, read.type, read.size, new TextDecoder().decode(read.body)],',
      "  crc: codec.crc32c(new TextEncoder().encode('123456789')),",
      "  same: again.crc32c(new TextEncoder().encode('123456789')) === instantiate(readFileSync(modulePath())).crc32c(new TextEncoder().encode('123456789')),",
      '  byName: byName === modulePath(),',
      '}));',
      '',
    ].join('\n'),
  );
  const ran = spawnSync(process.execPath, ['use.mjs'], { cwd: app, env, encoding: 'utf8', timeout: LIMIT });
  assert.equal(ran.status, 0, ran.stderr);
  assert.deepEqual(JSON.parse(ran.stdout), {
    codec: true,
    // The first frame of rust/testdata/frame3-go.txt: type 6 around the one byte 0x77, as Go wrote it.
    frame: '010000000600a146d5d15480dea777',
    read: ['ok', 6, 15, 'w'],
    // The check value of CRC-32C.
    crc: 0xe3069283,
    same: true,
    byName: true,
  });
});

test('the layout refuses what a package must not be', { skip: noModule }, (t) => {
  const dir = scratch(t);
  const env = process.env;

  const absent = stage(env, '--into', path.join(dir, 'a'), '--module', path.join(dir, 'no-such-file'));
  assert.equal(absent.status, 1);
  assert.match(absent.stderr, /is not there/);

  fs.writeFileSync(path.join(dir, 'text.wasm'), 'not a module');
  const other = stage(env, '--into', path.join(dir, 'b'), '--module', path.join(dir, 'text.wasm'));
  assert.equal(other.status, 1);
  assert.match(other.stderr, /not a WebAssembly module/);

  fs.mkdirSync(path.join(dir, 'c'));
  fs.writeFileSync(path.join(dir, 'c', 'left-over'), '');
  const full = stage(env, '--into', path.join(dir, 'c'), '--module', MODULE);
  assert.equal(full.status, 1);
  assert.match(full.stderr, /not empty/);

  const good = stage(env, '--into', path.join(dir, 'd'), '--module', MODULE);
  assert.equal(good.status, 0, good.stderr);
  assert.deepEqual(fs.readdirSync(path.join(dir, 'd')).sort(), FILES);
});
