'use strict';

// The npm package: laid out by scripts/node_package_staged.py, packed by npm, installed from the tarball into
// an empty directory with no network, and used from there. Nothing here publishes anything or asks a registry.
//
// DOSTOEVSKY_NODE_PACKAGE_ADDON names a library built WITHOUT the test seam for the system the tests run on
// (make node-package-test builds it). Without it, or without npm, the tests that need them are skipped, unless
// DOSTOEVSKY_NODE_PACKAGE_REQUIRED is set, which make sets: then a missing one is a failure.

const assert = require('node:assert/strict');
const { execFileSync, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const ROOT = path.join(__dirname, '..', '..', '..', '..');
const PACKAGE = path.join(__dirname, '..');
const STAGE = path.join(ROOT, 'scripts', 'node_package_staged.py');
const EXAMPLE = path.join(ROOT, 'examples', 'node-addon', 'quickstart.js');
const SYSTEM = `${process.platform}-${process.arch}`;
const ADDON = process.env.DOSTOEVSKY_NODE_PACKAGE_ADDON || '';
const NPM = process.env.NPM || 'npm';
const REQUIRED = Boolean(process.env.DOSTOEVSKY_NODE_PACKAGE_REQUIRED);
const LIMIT = 120000;

const manifest = JSON.parse(fs.readFileSync(path.join(PACKAGE, 'package.json'), 'utf8'));

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-node-package-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// An environment for npm and for the programs that use the installed package: no library named from outside,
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

function npmIsThere() {
  const asked = spawnSync(NPM, ['--version'], { encoding: 'utf8', timeout: LIMIT });
  return asked.status === 0;
}

// Why the tests that pack and install cannot run here, or false.
function missing() {
  if (!ADDON) {
    return 'DOSTOEVSKY_NODE_PACKAGE_ADDON names no library built without the test seam';
  }
  if (!fs.existsSync(ADDON)) {
    return `${ADDON} is not there`;
  }
  if (!npmIsThere()) {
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

// The package laid out, packed and installed: { app, installed, files } where `files` is what the tarball holds.
function installed(t) {
  const dir = scratch(t);
  const env = environment(dir);
  const stage = path.join(dir, 'stage');
  execFileSync('python3', [STAGE, '--into', stage, '--addon', `${SYSTEM}=${ADDON}`], {
    env: { ...env, PYTHONDONTWRITEBYTECODE: '1' },
    timeout: LIMIT,
  });
  const out = path.join(dir, 'out');
  fs.mkdirSync(out);
  const packed = JSON.parse(
    execFileSync(NPM, ['pack', '--json', '--pack-destination', out], { cwd: stage, env, encoding: 'utf8', timeout: LIMIT }),
  );
  assert.equal(packed.length, 1);
  const tarball = path.join(out, packed[0].filename);
  assert.ok(fs.statSync(tarball).size > 0);

  const app = path.join(dir, 'app');
  fs.mkdirSync(app);
  fs.writeFileSync(path.join(app, 'package.json'), JSON.stringify({ name: 'app', version: '0.0.0', private: true }));
  execFileSync(NPM, ['install', '--no-save', tarball], { cwd: app, env, encoding: 'utf8', timeout: LIMIT });
  return {
    app,
    env,
    installed: path.join(app, 'node_modules', manifest.name),
    files: packed[0].files.map((f) => f.path).sort(),
  };
}

function run(app, env, program) {
  return spawnSync(process.execPath, [program], { cwd: app, env, encoding: 'utf8', timeout: LIMIT });
}

test('the manifest: the version of the repository, nothing to depend on, nothing to run, not yet to be published', () => {
  assert.equal(manifest.version, fs.readFileSync(path.join(ROOT, 'VERSION'), 'utf8').trim());
  assert.equal(manifest.private, true);
  for (const kind of ['dependencies', 'optionalDependencies', 'peerDependencies', 'bundleDependencies', 'scripts']) {
    assert.equal(manifest[kind], undefined, `package.json has ${kind}`);
  }
  assert.deepEqual(manifest.files, ['index.js', 'index.d.ts', 'prebuilds/', 'README.md', 'LICENSE']);
  assert.equal(
    fs.readFileSync(path.join(PACKAGE, 'LICENSE'), 'utf8'),
    fs.readFileSync(path.join(ROOT, 'LICENSE'), 'utf8'),
    'the package carries the license of the repository',
  );
});

test('the tarball holds the interface, one library and nothing else', { skip }, (t) => {
  const { files, installed: dir } = installed(t);
  assert.deepEqual(
    files,
    ['LICENSE', 'README.md', 'index.d.ts', 'index.js', 'package.json', `prebuilds/${SYSTEM}/dostoevsky.node`].sort(),
  );
  // Installed, it is the same files: no library beside index.js, so only the prebuilt one can be loaded.
  assert.equal(fs.existsSync(path.join(dir, 'dostoevsky.node')), false);
  assert.deepEqual(fs.readFileSync(path.join(dir, 'prebuilds', SYSTEM, 'dostoevsky.node')), fs.readFileSync(ADDON));
  assert.deepEqual(fs.readFileSync(path.join(dir, 'index.js')), fs.readFileSync(path.join(PACKAGE, 'index.js')));
  assert.equal(fs.existsSync(path.join(dir, 'node_modules')), false);
});

test('the quickstart runs on the installed package, with the library the package carries', { skip }, (t) => {
  const { app, env } = installed(t);
  // The example as it is, but for the one line that finds the interface: by the package's name here.
  const example = fs.readFileSync(EXAMPLE, 'utf8');
  const local = "require('../../rust/crates/dostoevsky-node/index.js')";
  assert.equal(example.split(local).length, 2, 'the example finds the interface in one place');
  fs.writeFileSync(path.join(app, 'quickstart.js'), example.replace(local, `require(${JSON.stringify(manifest.name)})`));

  const first = spawnSync(process.execPath, ['quickstart.js', path.join(app, 'store')], { cwd: app, env, encoding: 'utf8', timeout: LIMIT });
  assert.equal(first.status, 0, first.stderr);
  assert.deepEqual(first.stdout.split('\n'), [
    'published at offset 0',
    'published again: offset 0',
    'read account-42 = paid',
    'billing is at 1 with state invoiced',
    'nothing after it yet: empty',
    '',
  ]);

  // The library of a package has no test seam, and an ES module finds the same names.
  fs.writeFileSync(
    path.join(app, 'names.mjs'),
    `import { open, Store } from ${JSON.stringify(manifest.name)};\n` +
      `import whole from ${JSON.stringify(manifest.name)};\n` +
      'console.log(typeof open, typeof Store, whole.testSeam === undefined);\n',
  );
  const names = run(app, env, 'names.mjs');
  assert.equal(names.status, 0, names.stderr);
  assert.equal(names.stdout, 'function function true\n');
});

test('where the package has no library for the system, the error says which it has and how to build one', { skip }, (t) => {
  const { app, env, installed: dir } = installed(t);
  fs.renameSync(path.join(dir, 'prebuilds', SYSTEM), path.join(dir, 'prebuilds', 'plan9-mips'));
  fs.writeFileSync(path.join(app, 'load.js'), `require(${JSON.stringify(manifest.name)});\n`);

  const other = run(app, env, 'load.js');
  assert.notEqual(other.status, 0);
  assert.match(other.stderr, new RegExp(`dostoevsky: no compiled library for ${SYSTEM}`));
  assert.match(other.stderr, /it has plan9-mips\./);
  assert.match(other.stderr, /scripts\/node_addon_built\.py/);
  assert.match(other.stderr, /DOSTOEVSKY_NODE_ADDON/);

  fs.rmSync(path.join(dir, 'prebuilds'), { recursive: true });
  const none = run(app, env, 'load.js');
  assert.notEqual(none.status, 0);
  assert.match(none.stderr, /it has none\./);

  // A library named from outside is taken before the package is looked through.
  const named = run(app, { ...env, DOSTOEVSKY_NODE_ADDON: ADDON }, 'load.js');
  assert.equal(named.status, 0, named.stderr);
});

test('the layout refuses what a package must not be', { skip: !ADDON || !fs.existsSync(ADDON) ? skip || 'no library' : false }, (t) => {
  const dir = scratch(t);
  const stage = (...args) =>
    spawnSync('python3', [STAGE, ...args], { env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' }, encoding: 'utf8', timeout: LIMIT });

  const none = stage('--into', path.join(dir, 'a'));
  assert.equal(none.status, 1);
  assert.match(none.stderr, /one --addon at least/);

  const twice = stage('--into', path.join(dir, 'b'), '--addon', `${SYSTEM}=${ADDON}`, '--addon', `${SYSTEM}=${ADDON}`);
  assert.equal(twice.status, 1);
  assert.match(twice.stderr, /two libraries/);

  const absent = stage('--into', path.join(dir, 'c'), '--addon', `${SYSTEM}=${path.join(dir, 'no-such-file')}`);
  assert.equal(absent.status, 1);
  assert.match(absent.stderr, /not a library/);

  const odd = stage('--into', path.join(dir, 'd'), '--addon', `../up=${ADDON}`);
  assert.equal(odd.status, 1);
  assert.match(odd.stderr, /SYSTEM=FILE/);

  fs.mkdirSync(path.join(dir, 'e'));
  fs.writeFileSync(path.join(dir, 'e', 'left-over'), '');
  const full = stage('--into', path.join(dir, 'e'), '--addon', `${SYSTEM}=${ADDON}`);
  assert.equal(full.status, 1);
  assert.match(full.stderr, /not empty/);

  const two = stage('--into', path.join(dir, 'f'), '--addon', `${SYSTEM}=${ADDON}`, '--addon', `other-system=${ADDON}`);
  assert.equal(two.status, 0, two.stderr);
  assert.deepEqual(fs.readdirSync(path.join(dir, 'f', 'prebuilds')).sort(), ['other-system', SYSTEM].sort());
  assert.deepEqual(fs.readdirSync(path.join(dir, 'f')).sort(), ['LICENSE', 'README.md', 'index.d.ts', 'index.js', 'package.json', 'prebuilds']);
});
