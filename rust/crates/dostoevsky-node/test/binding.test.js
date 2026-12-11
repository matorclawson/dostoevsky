'use strict';

// The addon's interface, in Node's own test runner: node --test test/

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const dostoevsky = require('../index.js');

const TOPICS = { events: 1, orders: 2 };

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-node-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function opened(t, dir, segmented) {
  const store = dostoevsky.open(dir, { segmented, node: 'a', nodes: ['a'], topics: TOPICS });
  t.after(() => store.close());
  return store;
}

function refused(code) {
  return (e) => e instanceof Error && e.code === code && typeof e.message === 'string';
}

// Every file under a directory, by its path from there.
function tree(dir, below = '') {
  const found = {};
  for (const entry of fs.readdirSync(path.join(dir, below), { withFileTypes: true })) {
    const name = path.join(below, entry.name);
    if (entry.isDirectory()) {
      Object.assign(found, tree(dir, name));
    } else {
      found[name] = fs.readFileSync(path.join(dir, name)).toString('base64');
    }
  }
  return found;
}

for (const segmented of [false, true]) {
  const format = segmented ? 'segmented' : 'legacy';

  test(`${format}: a record comes back as it was published`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    assert.deepEqual(store.truncated, { at: 0, bytes: 0 });

    const before = BigInt(Date.now()) * 1000000n;
    const first = store.publish('events', { key: 'k', value: 'first', id: 'id-1' });
    const after = BigInt(Date.now() + 1) * 1000000n;
    assert.equal(first.topic, 'events');
    assert.equal(first.partition, 0);
    assert.equal(first.offset, 0);
    assert.equal(first.key, 'k');
    assert.equal(first.id, 'id-1');
    assert.ok(Buffer.isBuffer(first.value));
    assert.equal(first.value.toString(), 'first');
    assert.equal(typeof first.time, 'bigint');
    assert.ok(first.time >= before && first.time <= after, `${before} <= ${first.time} <= ${after}`);
    assert.deepEqual(Object.keys(first), ['topic', 'partition', 'offset', 'key', 'value', 'id', 'time']);

    assert.deepEqual(store.read('events', 0, 0), first);
  });

  test(`${format}: bytes of every kind, no value and an empty value`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    const every = Buffer.from(Array.from({ length: 256 }, (_, i) => i));

    assert.deepEqual(store.publish('events', { value: every }).value, every);
    assert.deepEqual(store.publish('events', { value: new Uint8Array([1, 2, 3]) }).value, Buffer.from([1, 2, 3]));
    assert.deepEqual(store.publish('events', { value: new Uint8Array([9, 8, 7, 6]).subarray(1, 3) }).value, Buffer.from([8, 7]));
    assert.deepEqual(store.publish('events', { value: 'é <1> &  ' }).value, Buffer.from('é <1> &  ', 'utf8'));
    assert.equal(store.publish('events').value, null);
    assert.equal(store.publish('events', { value: null }).value, null);
    assert.deepEqual(store.publish('events', { value: Buffer.alloc(0) }).value, Buffer.alloc(0));

    // The legacy journal keeps no value apart from an empty one; a segmented store reads both back as empty.
    const none = segmented ? Buffer.alloc(0) : null;
    assert.deepEqual(store.read('events', 0, 0).value, every);
    assert.deepEqual(store.read('events', 0, 4).value, none);
    assert.deepEqual(store.read('events', 0, 5).value, none);
    assert.deepEqual(store.read('events', 0, 6).value, Buffer.alloc(0));

    const named = store.publish('events', { key: 'ключ <&> "q" \\ \t', value: 'v', id: 'идентификатор' });
    assert.equal(named.key, 'ключ <&> "q" \\ \t');
    assert.equal(named.id, 'идентификатор');
    assert.deepEqual(store.read('events', 0, named.offset), named);
  });

  test(`${format}: a repeated ID returns the first record, and is refused with other content`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    const first = store.publish('events', { key: 'k', value: 'one', id: 'same' });
    assert.deepEqual(store.publish('events', { key: 'k', value: 'one', id: 'same' }), first);
    assert.throws(() => store.publish('events', { key: 'k', value: 'another', id: 'same' }), refused('conflict'));
    assert.equal(store.publish('events', { value: 'next' }).offset, 1);
  });

  test(`${format}: the key chooses the partition`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    const seen = new Set();
    for (let i = 0; i < 32; i++) {
      const r = store.publish('orders', { key: `customer-${i}`, value: `${i}` });
      assert.ok(r.partition === 0 || r.partition === 1);
      assert.deepEqual(store.read('orders', r.partition, r.offset), r);
      assert.equal(store.publish('orders', { key: `customer-${i}`, value: 'again' }).partition, r.partition);
      seen.add(r.partition);
    }
    assert.equal(seen.size, 2);
  });

  test(`${format}: a group's position and state`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    for (let i = 0; i < 5; i++) {
      store.publish('events', { value: `${i}` });
    }
    assert.deepEqual(store.position('events', 0, 'g'), { next: 0, state: null });

    assert.equal(store.commit('events', 0, 'g', 0, 'after zero'), undefined);
    assert.deepEqual(store.position('events', 0, 'g'), { next: 1, state: Buffer.from('after zero') });

    store.commitBatch('events', 0, 'g', 1, 4, Buffer.from([0, 255]));
    assert.deepEqual(store.position('events', 0, 'g'), { next: 4, state: Buffer.from([0, 255]) });

    store.commit('events', 0, 'g', 4);
    assert.deepEqual(store.position('events', 0, 'g'), { next: 5, state: null });

    assert.throws(() => store.commit('events', 0, 'g', 0, 'stale'), refused('conflict'));
    assert.throws(() => store.commitBatch('events', 0, 'g', 5, 9), refused('conflict'));
    assert.deepEqual(store.position('events', 0, 'g'), { next: 5, state: null });
    assert.deepEqual(store.position('events', 0, 'other'), { next: 0, state: null });
  });

  test(`${format}: refusals carry the engine's code`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    store.publish('events', { value: 'only' });

    assert.throws(() => store.publish('missing', { value: 'v' }), refused('invalid'));
    assert.throws(() => store.read('events', 0, 1), refused('empty'));
    assert.throws(() => store.read('events', 0, -1), refused('invalid'));
    assert.throws(() => store.position('events', 0, 'not a name'), refused('invalid'));
    assert.throws(() => store.commitBatch('events', 0, 'g', 2, 2), refused('invalid'));
    assert.throws(() => store.publish('events', { id: 'x'.repeat(257) }), refused('limit'));
    assert.throws(() => store.publish('events', { key: 'x'.repeat(4097) }), refused('limit'));

    // Nothing that was refused was stored.
    assert.throws(() => store.read('events', 0, 1), refused('empty'));
  });

  test(`${format}: a closed store refuses, and closing again does nothing`, (t) => {
    const store = opened(t, path.join(scratch(t), 'store'), segmented);
    store.publish('events', { value: 'v' });
    assert.equal(store.close(), undefined);
    assert.equal(store.close(), undefined);
    assert.throws(() => store.publish('events', { value: 'v' }), refused('closed'));
    assert.throws(() => store.read('events', 0, 0), refused('closed'));
    assert.throws(() => store.position('events', 0, 'g'), refused('closed'));
    assert.throws(() => store.commit('events', 0, 'g', 0), refused('closed'));
  });

  test(`${format}: what was written is there when the store is opened again`, (t) => {
    const dir = path.join(scratch(t), 'store');
    const options = { segmented, node: 'a', nodes: ['a'], topics: TOPICS };
    let store = dostoevsky.open(dir, options);
    const written = [];
    for (let i = 0; i < 20; i++) {
      written.push(store.publish('events', { key: `k${i}`, value: `value ${i}`, id: `id-${i}` }));
    }
    store.commitBatch('events', 0, 'g', 0, 7, 'seven');
    store.close();

    store = dostoevsky.open(dir, options);
    t.after(() => store.close());
    assert.deepEqual(store.truncated, { at: 0, bytes: 0 });
    for (const r of written) {
      assert.deepEqual(store.read('events', 0, r.offset), r);
    }
    assert.deepEqual(store.position('events', 0, 'g'), { next: 7, state: Buffer.from('seven') });
    assert.deepEqual(store.publish('events', { key: 'k3', value: 'value 3', id: 'id-3' }), written[3]);
    assert.throws(() => store.publish('events', { key: 'k3', value: 'changed', id: 'id-3' }), refused('conflict'));
    assert.equal(store.publish('events', { value: 'new' }).offset, 20);
  });

  test(`${format}: a directory has one open store`, (t) => {
    const dir = path.join(scratch(t), 'store');
    const options = { segmented, node: 'a', nodes: ['a'], topics: TOPICS };
    const store = dostoevsky.open(dir, options);
    t.after(() => store.close());
    assert.throws(() => dostoevsky.open(dir, options), (e) => e instanceof Error && typeof e.code === 'string');
    store.close();
    dostoevsky.open(dir, options).close();
  });
}

test('a configuration the engine refuses', (t) => {
  const dir = path.join(scratch(t), 'store');
  assert.throws(() => dostoevsky.open(dir, { node: 'a', nodes: ['b'], topics: TOPICS }), refused('invalid'));
  assert.throws(() => dostoevsky.open(dir, { node: 'a', nodes: ['a'], topics: { events: 0 } }), refused('invalid'));
});

test('an argument of the wrong type never reaches the engine', (t) => {
  const store = opened(t, path.join(scratch(t), 'store'), false);
  assert.throws(() => dostoevsky.open(7), TypeError);
  assert.throws(() => dostoevsky.open('x', { segmented: 'yes' }), TypeError);
  assert.throws(() => dostoevsky.open('x', { nodes: 'a' }), TypeError);
  assert.throws(() => dostoevsky.open('x', { topics: { events: 1.5 } }), TypeError);
  assert.throws(() => store.publish(7), TypeError);
  assert.throws(() => store.publish('events', { key: 7 }), TypeError);
  assert.throws(() => store.publish('events', { value: 7 }), TypeError);
  assert.throws(() => store.publish('events', { id: null }), TypeError);
  assert.throws(() => store.read('events', '0', 0), TypeError);
  assert.throws(() => store.read('events', 0, 0.5), TypeError);
  assert.throws(() => store.read('events', 0, 2 ** 60), TypeError);
  assert.throws(() => store.position('events', 0, 7), TypeError);
  assert.throws(() => store.commit('events', 0, 'g', 0n), TypeError);
  assert.throws(() => store.commit('events', 0, 'g', 0, 7), TypeError);
  assert.throws(() => store.read('events', 0, 0), refused('empty'));
});

test('a string with half of a surrogate pair never reaches the engine', (t) => {
  const store = opened(t, path.join(scratch(t), 'store'), false);
  const halves = ['order-\ud800', 'order-\udc00', '\ud800order', 'a\udfffb', '\udc00\ud800'];
  const illFormed = (e) => e instanceof TypeError && /half of a surrogate pair/.test(e.message);

  for (const half of halves) {
    assert.throws(() => dostoevsky.open(half), illFormed);
    assert.throws(() => dostoevsky.open('x', { node: half }), illFormed);
    assert.throws(() => dostoevsky.open('x', { nodes: [half] }), illFormed);
    assert.throws(() => dostoevsky.open('x', { topics: { [half]: 1 } }), illFormed);
    assert.throws(() => store.publish(half), illFormed);
    assert.throws(() => store.publish('events', { key: half }), illFormed);
    assert.throws(() => store.publish('events', { id: half }), illFormed);
    assert.throws(() => store.publish('events', { value: half }), illFormed);
    assert.throws(() => store.read(half, 0, 0), illFormed);
    assert.throws(() => store.position(half, 0, 'g'), illFormed);
    assert.throws(() => store.position('events', 0, half), illFormed);
    assert.throws(() => store.commit(half, 0, 'g', 0), illFormed);
    assert.throws(() => store.commit('events', 0, half, 0), illFormed);
    assert.throws(() => store.commit('events', 0, 'g', 0, half), illFormed);
  }
  // Nothing of it was stored, and no directory was made for the stores that were refused.
  assert.throws(() => store.read('events', 0, 0), refused('empty'));
  assert.equal(fs.existsSync('x'), false);

  // Two IDs that differ only in such a half were once taken for one. Neither is stored now.
  assert.throws(() => store.publish('events', { id: 'order-\ud800', value: 'v' }), illFormed);
  assert.throws(() => store.publish('events', { id: 'order-\ud801', value: 'v' }), illFormed);

  // A whole pair is a character like any other, in every place a half is refused.
  const whole = store.publish('events', { key: 'k-\ud83d\ude00', id: 'id-\ud83d\ude00', value: '\ud83d\ude00' });
  assert.equal(whole.offset, 0);
  assert.equal(whole.key, 'k-\u{1f600}');
  assert.equal(whole.id, 'id-\u{1f600}');
  assert.deepEqual(whole.value, Buffer.from([0xf0, 0x9f, 0x98, 0x80]));
  assert.deepEqual(store.read('events', 0, 0), whole);
  // An ID that differs from it in a whole character is another ID.
  assert.equal(store.publish('events', { id: 'id-\ud83d\ude01', value: '\ud83d\ude00' }).offset, 1);
});

test('the library takes nothing but a store it opened for a store', (t) => {
  // The functions of the library itself, which index.js keeps to itself: a program can still load the file.
  const native = require(process.env.DOSTOEVSKY_NODE_ADDON || path.join(__dirname, '..', 'dostoevsky.node'));
  const notAStore = (e) => e instanceof Error && e.code === 'other' && /a store was expected/.test(e.message);
  const dir = path.join(scratch(t), 'store');
  const opened = native.open(dir, false, JSON.stringify({ Node: 'a', Nodes: ['a'], Topics: TOPICS }));
  t.after(() => native.close(opened.store));

  for (const other of [undefined, null, 0, 'store', {}, [], Buffer.alloc(8), () => {}, opened]) {
    assert.throws(() => native.publish(other, 'events', '', Buffer.from('v'), ''), notAStore);
    assert.throws(() => native.read(other, 'events', 0, 0), notAStore);
    assert.throws(() => native.position(other, 'events', 0, 'g'), notAStore);
    assert.throws(() => native.commit(other, 'events', 0, 'g', 0, 1, null), notAStore);
    assert.throws(() => native.close(other), notAStore);
  }
  // None of it reached the store, which still answers.
  assert.throws(() => native.read(opened.store, 'events', 0, 0), refused('empty'));
  assert.equal(native.publish(opened.store, 'events', '', Buffer.from('v'), '').offset, 0);
});

test('with the inputs fixed, two stores given the same calls hold the same bytes', { skip: !dostoevsky.testSeam && 'the library was built without the test seam' }, (t) => {
  for (const segmented of [false, true]) {
    const trees = [];
    const records = [];
    for (const name of ['one', 'two']) {
      const dir = path.join(scratch(t), name);
      dostoevsky.testSeam.fixInputs(1790000000000000000n, 1000n, 7n);
      const store = dostoevsky.open(dir, { segmented, node: 'a', nodes: ['a'], topics: TOPICS });
      const written = [];
      for (let i = 0; i < 10; i++) {
        written.push(store.publish(i % 2 ? 'orders' : 'events', { key: `k${i}`, value: `value ${i}`, id: i % 3 ? `id-${i}` : '' }));
      }
      dostoevsky.testSeam.advance(5000000000n);
      written.push(store.publish('events', { value: 'later' }));
      store.commitBatch('events', 0, 'g', 0, 3, 'three');
      store.close();
      trees.push(tree(dir));
      records.push(written);
    }
    assert.ok(Object.keys(trees[0]).length > 0);
    assert.deepEqual(trees[1], trees[0]);
    assert.deepEqual(records[1], records[0]);
    assert.equal(records[0][0].time >= 1790000000000000000n, true);
    assert.equal(records[0][10].time - records[0][9].time >= 5000000000n, true);
  }
});
