'use strict';

// Open a store in this process, publish a record, read it back, move a consumer group past it, close.
// Run from the repository root, after building the addon (docs/node.md):
//
//   node examples/node-addon/quickstart.js [directory]

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const dostoevsky = require('../../rust/crates/dostoevsky-node/index.js');

const dir = process.argv[2] || fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-quickstart-'));

const store = dostoevsky.open(dir, {
  node: 'app',
  nodes: ['app'],
  topics: { orders: 4 },
});

// The key chooses the partition. The record is on disk when publish returns.
const record = store.publish('orders', { key: 'account-42', id: 'order-918', value: 'paid' });
console.log(`published at offset ${record.offset}`);

// A retry with the same ID returns the record stored the first time.
const again = store.publish('orders', { key: 'account-42', id: 'order-918', value: 'paid' });
console.log(`published again: offset ${again.offset}`);

const read = store.read('orders', record.partition, record.offset);
console.log(`read ${read.key} = ${read.value.toString()}`);

// A consumer group's position and its state move together, in one step. The group commits the record only
// if that is where it stands, so running this again on the same directory changes nothing.
if (store.position('orders', record.partition, 'billing').next === record.offset) {
  store.commit('orders', record.partition, 'billing', record.offset, 'invoiced');
}
const position = store.position('orders', record.partition, 'billing');
console.log(`billing is at ${position.next} with state ${position.state.toString()}`);

// What the engine refuses is thrown as an Error with a code.
try {
  store.read('orders', record.partition, record.offset + 1);
} catch (e) {
  console.log(`nothing after it yet: ${e.code}`);
}

store.close();
