'use strict';

// Each engine opens the other's store: the addon (the Rust engine) and the Go engine through its conformance
// driver. DOSTOEVSKY_GO_DRIVER names the Go driver (cmd/dost-conform); without it the tests are skipped, unless
// DOSTOEVSKY_GO_DRIVER_REQUIRED is set, as `make node-binding-test` sets it.

const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const dostoevsky = require('../index.js');

const driver = process.env.DOSTOEVSKY_GO_DRIVER;
const skip = !driver && !process.env.DOSTOEVSKY_GO_DRIVER_REQUIRED && 'DOSTOEVSKY_GO_DRIVER is not set';
const TOPICS = { events: 1, orders: 2 };

function scratch(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-cross-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// Sends the requests to a new Go driver and returns its replies. Every request must be answered.
function go(requests) {
  assert.ok(driver, 'DOSTOEVSKY_GO_DRIVER must name the Go conformance driver');
  const input = requests.map((q) => JSON.stringify(q) + '\n').join('');
  const ran = spawnSync(path.resolve(driver), [], { input, encoding: 'utf8', maxBuffer: 1 << 26 });
  assert.equal(ran.error, undefined);
  assert.equal(ran.status, 0, ran.stderr);
  const replies = ran.stdout.split('\n').filter((line) => line !== '').map((line) => JSON.parse(line));
  assert.equal(replies.length, requests.length, ran.stdout);
  return replies;
}

// A record of the addon as the Go driver's reply has it.
function asReply(r) {
  return {
    topic: r.topic,
    partition: r.partition,
    offset: r.offset,
    key: r.key,
    value: r.value === null ? null : r.value.toString('base64'),
    id: r.id,
    time: r.time.toString(),
  };
}

function base64(text) {
  return Buffer.from(text, 'utf8').toString('base64');
}

for (const segmented of [false, true]) {
  const format = segmented ? 'segmented' : 'legacy';
  const options = { segmented, node: 'a', nodes: ['a'], topics: TOPICS };
  const open = (dir) => ({ op: 'open', dir, segmented, node: 'a', nodes: ['a'], topics: TOPICS });

  test(`${format}: the Go engine opens a store the addon wrote, and the addon opens it again`, { skip }, (t) => {
    const dir = path.join(scratch(t), 'store');
    let store = dostoevsky.open(dir, options);
    const written = [
      store.publish('events', { key: 'k1', value: 'first', id: 'id-1' }),
      store.publish('events', { value: 'é <2> &' }),
      store.publish('events', { key: 'none' }),
      store.publish('events', { value: Buffer.alloc(0), id: 'empty' }),
    ];
    const order = store.publish('orders', { key: 'customer-7', value: 'order', id: 'order-1' });
    store.commitBatch('events', 0, 'g', 0, 3, 'three');
    // What the store holds is what a read gives: a segmented store reads a record without a value as an empty one.
    for (let i = 0; i < written.length; i++) {
      written[i] = store.read('events', 0, i);
    }
    store.close();

    const replies = go([
      open(dir),
      { op: 'read', topic: 'events', partition: 0, offset: 0 },
      { op: 'read', topic: 'events', partition: 0, offset: 1 },
      { op: 'read', topic: 'events', partition: 0, offset: 2 },
      { op: 'read', topic: 'events', partition: 0, offset: 3 },
      { op: 'read', topic: 'events', partition: 0, offset: 4 },
      { op: 'read', topic: 'orders', partition: order.partition, offset: 0 },
      { op: 'position', topic: 'events', partition: 0, group: 'g' },
      { op: 'publish', topic: 'events', key: 'k1', value: base64('first'), id: 'id-1' },
      { op: 'publish', topic: 'events', key: 'from go', value: base64('written by go'), id: 'go-1' },
      { op: 'commit_batch', topic: 'events', partition: 0, group: 'g', offset: 3, next: 5, state: base64('five') },
      { op: 'close' },
    ]);
    assert.deepEqual(replies[0], { ok: true, result: { truncated_at: 0, truncated_bytes: 0 } });
    for (let i = 0; i < 4; i++) {
      assert.deepEqual(replies[1 + i], { ok: true, result: asReply(written[i]) });
    }
    assert.equal(replies[5].ok, false);
    assert.equal(replies[5].error, 'empty');
    assert.deepEqual(replies[6], { ok: true, result: asReply(order) });
    assert.deepEqual(replies[7], { ok: true, result: { next: 3, state: base64('three') } });
    // The ID the addon stored is known to the Go engine.
    assert.deepEqual(replies[8], { ok: true, result: asReply(written[0]) });
    assert.equal(replies[9].ok, true);
    assert.equal(replies[9].result.offset, 4);
    assert.deepEqual(replies[10], { ok: true });
    assert.deepEqual(replies[11], { ok: true });

    store = dostoevsky.open(dir, options);
    t.after(() => store.close());
    assert.deepEqual(store.truncated, { at: 0, bytes: 0 });
    for (const r of written) {
      assert.deepEqual(store.read('events', 0, r.offset), r);
    }
    const fromGo = store.read('events', 0, 4);
    assert.deepEqual(asReply(fromGo), replies[9].result);
    assert.equal(fromGo.value.toString(), 'written by go');
    assert.deepEqual(store.position('events', 0, 'g'), { next: 5, state: Buffer.from('five') });
    // The ID the Go engine stored is known to the addon.
    assert.deepEqual(store.publish('events', { key: 'from go', value: 'written by go', id: 'go-1' }), fromGo);
    assert.throws(() => store.publish('events', { key: 'from go', value: 'changed', id: 'go-1' }), (e) => e.code === 'conflict');
    assert.equal(store.publish('events', { value: 'sixth' }).offset, 5);
  });

  test(`${format}: the addon opens a store the Go engine wrote, and the Go engine opens it again`, { skip }, (t) => {
    const dir = path.join(scratch(t), 'store');
    const first = go([
      open(dir),
      { op: 'publish', topic: 'events', key: 'k1', value: base64('first'), id: 'id-1' },
      { op: 'publish', topic: 'events', value: base64('é <2> &') },
      { op: 'publish', topic: 'events', key: 'none' },
      { op: 'publish', topic: 'orders', key: 'customer-7', value: '', id: 'order-1' },
      { op: 'commit_batch', topic: 'events', partition: 0, group: 'g', offset: 0, next: 2, state: base64('two') },
      { op: 'close' },
    ]);
    for (const reply of first) {
      assert.equal(reply.ok, true, JSON.stringify(reply));
    }

    const store = dostoevsky.open(dir, options);
    assert.deepEqual(store.truncated, { at: 0, bytes: 0 });
    // A publish answers with the record as it was given; a segmented store reads one without a value as empty.
    const stored = (r) => (segmented && r.value === null ? { ...r, value: '' } : r);
    for (let i = 0; i < 3; i++) {
      assert.deepEqual(asReply(store.read('events', 0, i)), stored(first[1 + i].result));
    }
    assert.deepEqual(store.read('events', 0, 2).value, segmented ? Buffer.alloc(0) : null);
    const order = first[4].result;
    assert.deepEqual(asReply(store.read('orders', order.partition, 0)), order);
    assert.deepEqual(store.read('orders', order.partition, 0).value, Buffer.alloc(0));
    assert.deepEqual(store.position('events', 0, 'g'), { next: 2, state: Buffer.from('two') });
    assert.deepEqual(asReply(store.publish('events', { key: 'k1', value: 'first', id: 'id-1' })), first[1].result);
    const added = store.publish('events', { key: 'from node', value: 'written by the addon', id: 'node-1' });
    assert.equal(added.offset, 3);
    store.commit('events', 0, 'g', 2, 'three');
    store.close();

    const again = go([
      open(dir),
      { op: 'read', topic: 'events', partition: 0, offset: 0 },
      { op: 'read', topic: 'events', partition: 0, offset: 3 },
      { op: 'position', topic: 'events', partition: 0, group: 'g' },
      { op: 'publish', topic: 'events', key: 'from node', value: base64('written by the addon'), id: 'node-1' },
      { op: 'close' },
    ]);
    assert.deepEqual(again[0], { ok: true, result: { truncated_at: 0, truncated_bytes: 0 } });
    assert.deepEqual(again[1], first[1]);
    assert.deepEqual(again[2], { ok: true, result: asReply(added) });
    assert.deepEqual(again[3], { ok: true, result: { next: 3, state: base64('three') } });
    assert.deepEqual(again[4], { ok: true, result: asReply(added) });
    assert.deepEqual(again[5], { ok: true });
  });
}
