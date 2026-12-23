'use strict';

// The compartment calls of an addon built with the sdk18 feature, loaded from DOSTOEVSKY_NODE_SDK18_ADDON.

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const ADDON = process.env.DOSTOEVSKY_NODE_SDK18_ADDON;
const KEY = Buffer.alloc(32, 4);

// Reads the compartment in a process of its own, so what it finds came from disk.
const READ = `
const a = require(process.argv[1]);
a.vault18('open', process.argv[2], 'a', Buffer.alloc(32, 4), false);
const search = (q) => a.vault18('search', q, 1, undefined, undefined);
process.stdout.write(JSON.stringify([search('alpha'), search('beta')]));
`;

test('a compartment keeps its rows across processes and refuses what it should', { skip: ADDON ? false : 'no sdk18 addon' }, (t) => {
  const addon = require(path.resolve(ADDON));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-sdk18-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const open = (key) => addon.vault18('persist', dir, 'a', key, false);
  // Every call of vault18 takes five arguments.
  const vault = (op, a, b) => addon.vault18(op, a, b, undefined, undefined);

  const lineage = (op) => addon.vault18(op, dir, 'n', KEY, false);
  assert.throws(() => lineage('openExisting'), { code: 'MissingAnchor' });
  lineage('createNew');
  vault('close');
  assert.throws(() => lineage('createNew'));
  lineage('openExisting');
  vault('close');
  addon.vault18('createNew', dir, 'r', KEY, false);
  const d0 = (request) => JSON.parse(vault('d0', JSON.stringify(request)));
  d0({ op: 'put', rows: [{ id: 'lab/doc/one', order: 1, text: 'ginger tea at noon' }] });
  assert.deepEqual(d0({ op: 'rank', query: 'ginger' }).hits.map((hit) => hit.id), ['lab/doc/one']);
  assert.throws(() => d0({ op: 'rank', query: 'tea', scope: 'other' }));
  d0({ op: 'put', rows: [{ id: 'lab/doc/two', order: 1, text: 'ginger cake', date: '2026-03-02' }] });
  const dated = d0({ op: 'rank', query: 'ginger', mode: 'and', dateFrom: '2026-03-01', maxSnippetBytes: 200 });
  assert.deepEqual(dated.hits.map((hit) => hit.id), ['lab/doc/two']);
  const page = d0({ op: 'rank', query: 'ginger', limit: 1 });
  assert.equal(d0({ op: 'rank', query: 'ginger', limit: 1, cursor: page.next_cursor }).hits.length, 1);
  assert.equal(vault('degradedSlots'), 0);
  vault('close');

  assert.match(addon.vault18('durabilityScope', dir, undefined, undefined, undefined), /^(local_filesystem|guest_os_only_virtiofs)$/);

  addon.vault18('createNew', dir, 'w', KEY, false);
  vault('put', Buffer.from('lab/doc/k\t1\talpha\n'));
  vault('close');
  const wal = path.join(dir, 'w.wal');
  fs.truncateSync(wal, fs.statSync(wal).size - 1);
  assert.throws(
    () => addon.vault18('openExisting', dir, 'w', KEY, false),
    (e) => e.code === 'WalTruncatedBelowCheckpoint' && e.expected_seq === 1 && e.observed_bytes === e.expected_end - 1,
  );

  addon.vault18('createNew', dir, 'g', KEY, false);
  vault('writer', 'shared');
  assert.throws(() => vault('search', 'alpha', 1));
  assert.equal(vault('writerPut', 'shared', Buffer.from('lab/doc/k\t1\talpha\n')), 1);
  vault('writerFlush', 'shared');
  vault('writerClose', 'shared');
  assert.throws(() => vault('writerPut', 'shared', Buffer.from('lab/doc/k\t1\talpha\n')), /closed/);
  addon.vault18('openExisting', dir, 'g', KEY, false);
  assert.equal(vault('search', 'alpha', 1), 'lab/doc/k');
  vault('close');

  open(KEY);
  t.after(() => vault('close'));
  assert.throws(() => vault('put', Buffer.from('lab/doc/k\t1\talpha\nbad\n')));
  assert.equal(vault('search', 'alpha', 1), '');
  assert.equal(vault('put', Buffer.from('lab/doc/k\t1\talpha\n')), 1);
  vault('put', Buffer.from('lab/doc/k\t2\tbeta\n'));
  vault('flush');
  vault('close');
  assert.throws(() => vault('search', 'beta', 1));

  const read = execFileSync(process.execPath, ['-e', READ, path.resolve(ADDON), dir], { encoding: 'utf8' });
  assert.deepEqual(JSON.parse(read), ['', 'lab/doc/k']);
  assert.throws(() => open(Buffer.alloc(32, 5)));
});
