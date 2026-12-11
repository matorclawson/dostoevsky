'use strict';

// The example of docs/node.md: it runs, it prints what the page says it prints, a second run on the same
// directory finds the first run's record, and the page shows the file as it is.

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const ROOT = path.join(__dirname, '..', '..', '..', '..');
const EXAMPLE = path.join(ROOT, 'examples', 'node-addon', 'quickstart.js');
const PAGE = path.join(ROOT, 'docs', 'node.md');

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-node-example-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function run(dir) {
  return execFileSync(process.execPath, [EXAMPLE, dir], { encoding: 'utf8', timeout: 60000 }).split('\n');
}

// What the page shows as the example's output: the block after the line that runs it.
function shown(page, opening) {
  const from = page.indexOf(opening);
  assert.notEqual(from, -1, `docs/node.md has no block that opens with ${JSON.stringify(opening)}`);
  const start = from + opening.length;
  return page.slice(start, page.indexOf('\n```\n', start) + 1);
}

test('the example of the page runs and prints what the page says', (t) => {
  const dir = path.join(scratch(t), 'store');
  const page = fs.readFileSync(PAGE, 'utf8');
  const lines = run(dir);

  assert.deepEqual(lines, [
    'published at offset 0',
    'published again: offset 0',
    'read account-42 = paid',
    'billing is at 1 with state invoiced',
    'nothing after it yet: empty',
    '',
  ]);
  assert.equal(shown(page, '```text\n'), lines.join('\n'));
});

test('a second run on the same directory finds what the first left and prints the same', (t) => {
  const dir = path.join(scratch(t), 'store');
  assert.deepEqual(run(dir), run(dir));
});

test('the page shows the example as it is in the file', () => {
  const page = fs.readFileSync(PAGE, 'utf8');
  assert.equal(shown(page, '```js\n'), fs.readFileSync(EXAMPLE, 'utf8'));
});
