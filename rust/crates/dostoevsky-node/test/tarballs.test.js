'use strict';

// scripts/npm_tarballs_built.py: what it writes down when all is in order, with names and without, and what it
// refuses. The script makes the files that someone will publish, so its refusals are tested one by one. Nothing
// here publishes anything or asks a registry.
//
// DOSTOEVSKY_NPM_TARBALLS_ADDON names a library built WITHOUT the test seam for the system the tests run on, and
// DOSTOEVSKY_NPM_TARBALLS_MODULE the built WebAssembly module (make npm-tarballs-test builds both). Without
// them, or without npm, the tests that pack are skipped, unless DOSTOEVSKY_NPM_TARBALLS_REQUIRED is set, which
// make sets: then a missing one is a failure. The refusals that come before anything is packed need neither.

const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const ROOT = path.join(__dirname, '..', '..', '..', '..');
const SCRIPTS = ['npm_tarballs_built.py', 'node_package_staged.py', 'wasm_package_staged.py'];
const PACKAGES = [path.join('rust', 'crates', 'dostoevsky-node'), path.join('rust', 'crates', 'dostoevsky-wasm')];
const SYSTEM = `${process.platform}-${process.arch}`;
const ADDON = process.env.DOSTOEVSKY_NPM_TARBALLS_ADDON || '';
const MODULE = process.env.DOSTOEVSKY_NPM_TARBALLS_MODULE || '';
const NPM = process.env.NPM || 'npm';
const REQUIRED = Boolean(process.env.DOSTOEVSKY_NPM_TARBALLS_REQUIRED);
const LIMIT = 600000;

const VERSION = fs.readFileSync(path.join(ROOT, 'VERSION'), 'utf8').trim();
const manifests = PACKAGES.map((dir) => fs.readFileSync(path.join(ROOT, dir, 'package.json'), 'utf8'));
const placeholders = manifests.map((text) => JSON.parse(text).name);

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-npm-tarballs-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function digest(algorithm, file, encoding) {
  return crypto.createHash(algorithm).update(fs.readFileSync(file)).digest(encoding);
}

// The script run from a repository (this one, unless another root is given) with these arguments.
function built(args, root = ROOT) {
  return spawnSync('python3', [path.join(root, 'scripts', SCRIPTS[0]), '--npm', NPM, '--node', process.execPath, ...args], {
    env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' },
    encoding: 'utf8',
    timeout: LIMIT,
  });
}

// The arguments that name the two things to pack.
function libraries(addon = ADDON, module = MODULE) {
  return ['--addon', `${SYSTEM}=${addon}`, '--module', module];
}

// Why the tests that pack cannot run here, or false.
function missing() {
  if (!ADDON) {
    return 'DOSTOEVSKY_NPM_TARBALLS_ADDON names no library built without the test seam';
  }
  if (!fs.existsSync(ADDON)) {
    return `${ADDON} is not there`;
  }
  if (!MODULE) {
    return 'DOSTOEVSKY_NPM_TARBALLS_MODULE names no WebAssembly module';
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
  test('the tarballs can be packed here', () => {
    assert.fail(`the tarballs' tests were required and cannot run: ${why}`);
  });
}
const skip = why && !REQUIRED ? why : false;

// What a run that succeeded left in its directory, checked against the files themselves: the record, with
// `addon` and `wasm` as its two tarballs.
function recorded(out, names) {
  const record = JSON.parse(fs.readFileSync(path.join(out, 'TARBALLS.json'), 'utf8'));
  const [addon, wasm] = record.tarballs;
  assert.equal(record.published, false);
  assert.equal(record['version of the repository'], VERSION);
  assert.deepEqual([addon.name, wasm.name], names);
  assert.deepEqual(
    fs.readdirSync(out).sort(),
    ['TARBALLS.json', 'TARBALLS.txt', addon.file, wasm.file].sort(),
    'the directory holds the two tarballs and the two records, and no scratch',
  );
  const text = fs.readFileSync(path.join(out, 'TARBALLS.txt'), 'utf8');
  assert.match(text, /^NOT PUBLISHED\. No registry was asked and no token was read\.\n/);
  for (const tarball of [addon, wasm]) {
    const file = path.join(out, tarball.file);
    assert.equal(tarball.version, VERSION);
    assert.equal(tarball.size, fs.statSync(file).size);
    assert.equal(tarball.sha256, digest('sha256', file, 'hex'));
    assert.equal(tarball.integrity, `sha512-${digest('sha512', file, 'base64')}`);
    assert.match(tarball['installed and used'], /^ok, offline, with v\d+\./);
    assert.ok(text.includes(`  sha256     ${tarball.sha256}\n`), `TARBALLS.txt has the SHA-256 of ${tarball.file}`);
    assert.ok(text.includes(`  integrity  ${tarball.integrity}\n`), `TARBALLS.txt has the integrity of ${tarball.file}`);
    for (const inside of tarball.files) {
      const line = `  ${inside.sha256}  ${String(inside.size).padStart(8)}  ${inside.path}\n`;
      assert.ok(text.includes(line), `TARBALLS.txt has ${inside.path}`);
    }
  }
  const library = addon.files.find((f) => f.path === `package/prebuilds/${SYSTEM}/dostoevsky.node`);
  assert.equal(library?.sha256, digest('sha256', ADDON, 'hex'), 'the tarball holds the library that was given');
  const module = wasm.files.find((f) => f.path === 'package/dostoevsky_wasm.wasm');
  assert.equal(module?.sha256, digest('sha256', MODULE, 'hex'), 'the tarball holds the module that was given');
  return { record, addon, wasm, text };
}

// Nothing was written down: no record, whatever else the directory holds.
function nothingRecorded(out) {
  assert.equal(fs.existsSync(path.join(out, 'TARBALLS.json')), false, 'TARBALLS.json was written');
  assert.equal(fs.existsSync(path.join(out, 'TARBALLS.txt')), false, 'TARBALLS.txt was written');
  assert.equal(fs.existsSync(path.join(out, 'work')), false, 'the scratch was left');
}

test('without names: the placeholders of the repository, marked private, which npm refuses to publish', { skip }, (t) => {
  const out = path.join(scratch(t), 'out');
  const ran = built(['--into', out, ...libraries()]);
  assert.equal(ran.status, 0, ran.stderr);
  const { record, addon, wasm } = recorded(out, placeholders);
  assert.equal(addon.private, true);
  assert.equal(wasm.private, true);
  assert.match(record.names, /placeholders, marked private/);
});

test('with names: the tarballs carry them and are not private; the manifests of the repository stay as they were', { skip }, (t) => {
  const out = path.join(scratch(t), 'out');
  const ran = built(['--into', out, ...libraries(), '--addon-name', '@scope-of-a-test/addon', '--wasm-name', 'codec-of-a-test']);
  assert.equal(ran.status, 0, ran.stderr);
  const { record, addon, wasm } = recorded(out, ['@scope-of-a-test/addon', 'codec-of-a-test']);
  assert.equal(addon.private, false);
  assert.equal(wasm.private, false);
  assert.match(record.names, /^given/);
  assert.equal(addon.file, `scope-of-a-test-addon-${VERSION}.tgz`);
  assert.equal(wasm.file, `codec-of-a-test-${VERSION}.tgz`);
  assert.deepEqual(
    PACKAGES.map((dir) => fs.readFileSync(path.join(ROOT, dir, 'package.json'), 'utf8')),
    manifests,
  );
});

test('names are refused before anything is made: one without the other, one npm does not take, two the same', (t) => {
  const dir = scratch(t);
  const out = path.join(dir, 'out');
  // The libraries need not be there: these refusals come first.
  const rest = ['--into', out, ...libraries(path.join(dir, 'no-library'), path.join(dir, 'no-module'))];

  for (const one of [['--addon-name', 'a-name'], ['--wasm-name', 'a-name']]) {
    const ran = built([...rest, ...one]);
    assert.equal(ran.status, 1, one[0]);
    assert.match(ran.stderr, /give both names or neither/);
  }

  const long = 'a'.repeat(215);
  for (const bad of ['Upper', 'two words', '../above', '.hidden', '_under', '@scope', '@scope/', 'a/b', '@Scope/a', long]) {
    for (const names of [['--addon-name', bad, '--wasm-name', 'good'], ['--addon-name', 'good', '--wasm-name', bad]]) {
      const ran = built([...rest, ...names]);
      assert.equal(ran.status, 1, `${names[0]} ${bad.slice(0, 20)}`);
      assert.match(ran.stderr, /is not a name npm takes/, bad.slice(0, 20));
    }
  }

  const same = built([...rest, '--addon-name', 'one-name', '--wasm-name', 'one-name']);
  assert.equal(same.status, 1);
  assert.match(same.stderr, /distinct tarball names/);

  for (const [addon, wasm] of [['@review-kit/codec', 'review-kit-codec'], ['a-b-c', '@a-b/c'], ['@a/b-c', '@a-b/c']]) {
    const collision = built([...rest, '--addon-name', addon, '--wasm-name', wasm]);
    assert.equal(collision.status, 1, `${addon} ${wasm}`);
    assert.match(collision.stderr, /distinct tarball names/);
  }

  assert.equal(fs.existsSync(out), false, 'a refused run made the directory');
});

test('a directory that is not empty is refused and left as it was', (t) => {
  const dir = scratch(t);
  const out = path.join(dir, 'out');
  fs.mkdirSync(out);
  fs.writeFileSync(path.join(out, 'left-over'), 'kept');
  const ran = built(['--into', out, ...libraries(path.join(dir, 'no-library'), path.join(dir, 'no-module'))]);
  assert.equal(ran.status, 1);
  assert.match(ran.stderr, /is not empty/);
  assert.deepEqual(fs.readdirSync(out), ['left-over']);
  assert.equal(fs.readFileSync(path.join(out, 'left-over'), 'utf8'), 'kept');
});

test('a library that is not there, and a module that is not one, write nothing down', { skip }, (t) => {
  const dir = scratch(t);

  const absent = path.join(dir, 'absent');
  const noLibrary = built(['--into', absent, ...libraries(path.join(dir, 'no-library'), MODULE)]);
  assert.equal(noLibrary.status, 1);
  assert.match(noLibrary.stderr, /is not a library/);
  nothingRecorded(absent);

  fs.writeFileSync(path.join(dir, 'text.wasm'), 'not a module');
  const other = path.join(dir, 'other');
  const noModule = built(['--into', other, ...libraries(ADDON, path.join(dir, 'text.wasm'))]);
  assert.equal(noModule.status, 1);
  assert.match(noModule.stderr, /not a WebAssembly module/);
  nothingRecorded(other);
});

test('a version unlike VERSION writes nothing down', { skip }, (t) => {
  // A copy of what the script reads of a repository, with another VERSION: the manifests no longer agree with it.
  const dir = scratch(t);
  const copy = path.join(dir, 'repository');
  fs.mkdirSync(path.join(copy, 'scripts'), { recursive: true });
  for (const script of SCRIPTS) {
    fs.copyFileSync(path.join(ROOT, 'scripts', script), path.join(copy, 'scripts', script));
  }
  PACKAGES.forEach((packageDir, i) => {
    fs.mkdirSync(path.join(copy, packageDir), { recursive: true });
    for (const name of ['package.json', ...JSON.parse(manifests[i]).files]) {
      const from = path.join(ROOT, packageDir, name);
      if (fs.existsSync(from) && fs.statSync(from).isFile()) {
        fs.copyFileSync(from, path.join(copy, packageDir, name));
      }
    }
  });

  // The copy itself is in order: with the version of the repository it packs.
  fs.writeFileSync(path.join(copy, 'VERSION'), `${VERSION}\n`);
  const good = path.join(dir, 'good');
  const packs = built(['--into', good, ...libraries()], copy);
  assert.equal(packs.status, 0, packs.stderr);
  recorded(good, placeholders);

  fs.writeFileSync(path.join(copy, 'VERSION'), '999.0.0\n');
  const out = path.join(dir, 'out');
  const ran = built(['--into', out, ...libraries()], copy);
  assert.equal(ran.status, 1);
  assert.match(ran.stderr, /VERSION says 999\.0\.0/);
  nothingRecorded(out);
  assert.deepEqual(fs.readdirSync(out), [], 'no tarball was packed');
});
