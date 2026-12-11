'use strict';

// The Node interface of the Rust engine: one store in this process, opened from a directory.
//
// Every call is synchronous and runs on the JavaScript thread. publish returns when its record is durable.
// An engine refusal is thrown as an Error whose `code` is the engine's name for it: 'invalid', 'closed',
// 'conflict', 'empty', 'expired', 'limit', 'owner', ... and 'other' for a failure without a name.
// An argument of the wrong type is a TypeError and never reaches the engine, and so is a string that holds half
// of a surrogate pair.

const fs = require('node:fs');
const path = require('node:path');

// True on a Linux whose C library is not glibc (musl, as on Alpine): a library built against glibc does not
// load there. Node's own report names the glibc it runs on, and names none on any other C library.
function withoutGlibc() {
  if (process.platform !== 'linux') {
    return false;
  }
  try {
    return !process.report.getReport().header.glibcVersionRuntime;
  } catch {
    return false; // No report to ask: the load itself will say.
  }
}

// Where the compiled library is, looked for in this order:
//   1. the file DOSTOEVSKY_NODE_ADDON names;
//   2. dostoevsky.node beside this file, where a build from the repository puts it;
//   3. prebuilds/<platform>-<arch>/dostoevsky.node, which the package carries for the systems it was built for.
// On a system the package has no library for, the error says so, names the systems it has, and says how to build.
function library() {
  if (process.env.DOSTOEVSKY_NODE_ADDON) {
    return process.env.DOSTOEVSKY_NODE_ADDON;
  }
  const beside = path.join(__dirname, 'dostoevsky.node');
  if (fs.existsSync(beside)) {
    return beside;
  }
  const prebuilds = path.join(__dirname, 'prebuilds');
  const musl = withoutGlibc();
  const system = `${process.platform}-${process.arch}`;
  const prebuilt = path.join(prebuilds, system, 'dostoevsky.node');
  if (!musl && fs.existsSync(prebuilt)) {
    return prebuilt;
  }
  let carried = [];
  try {
    carried = fs.readdirSync(prebuilds).sort();
  } catch {
    // No prebuilds at all: a checkout of the repository in which nothing was built yet.
  }
  let has = 'it has none';
  if (carried.length) {
    const glibc = carried.some((name) => name.startsWith('linux-')) ? ' (Linux with glibc)' : '';
    has = `it has ${carried.join(', ')}${glibc}`;
  }
  throw new Error(
    `dostoevsky: no compiled library for ${system}${musl ? ' without glibc' : ''} here: ${has}. ` +
      'Build one from the repository (python3 scripts/node_addon_built.py --into DIRECTORY) ' +
      'and name the file in DOSTOEVSKY_NODE_ADDON.',
  );
}

const native = require(library());

// Half of a surrogate pair with no other half beside it. Such a string has no UTF-8 form: an encoder writes
// U+FFFD in its place, and two strings that differ only there become the same bytes.
const LONE_SURROGATE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;

// A string the engine can hold as it is. One with half of a surrogate pair is refused here: stored, it would
// be another string, and two IDs that differ only in that half would be taken for one.
function wellFormed(name, v) {
  if (LONE_SURROGATE.test(v)) {
    throw new TypeError(`dostoevsky: ${name} holds half of a surrogate pair, which no UTF-8 text can hold`);
  }
  return v;
}

function text(name, v) {
  if (typeof v !== 'string') {
    throw new TypeError(`dostoevsky: ${name} must be a string`);
  }
  return wellFormed(name, v);
}

function whole(name, v) {
  if (!Number.isSafeInteger(v)) {
    throw new TypeError(`dostoevsky: ${name} must be a whole number`);
  }
  return v;
}

// Bytes for the engine: a Buffer, or null for no bytes at all, which the legacy journal keeps apart from an
// empty value.
function bytes(name, v) {
  if (v === undefined || v === null) {
    return null;
  }
  if (typeof v === 'string') {
    return Buffer.from(wellFormed(name, v), 'utf8');
  }
  if (Buffer.isBuffer(v)) {
    return v;
  }
  if (v instanceof Uint8Array) {
    return Buffer.from(v.buffer, v.byteOffset, v.byteLength);
  }
  throw new TypeError(`dostoevsky: ${name} must be a Buffer, a Uint8Array, a string or null`);
}

// The engine's configuration, as the JSON of its Config.
function config(options) {
  const c = {};
  if (options.node !== undefined) {
    c.Node = text('node', options.node);
  }
  if (options.nodes !== undefined) {
    if (!Array.isArray(options.nodes)) {
      throw new TypeError('dostoevsky: nodes must be an array of strings');
    }
    c.Nodes = options.nodes.map((n) => text('a node', n));
  }
  if (options.topics !== undefined) {
    if (options.topics === null || typeof options.topics !== 'object' || Array.isArray(options.topics)) {
      throw new TypeError('dostoevsky: topics must be an object of partition counts');
    }
    c.Topics = {};
    for (const [topic, count] of Object.entries(options.topics)) {
      c.Topics[text('a topic', topic)] = whole(`the partition count of ${topic}`, count);
    }
  }
  return JSON.stringify(c);
}

class Store {
  #store;

  constructor(opened) {
    this.#store = opened.store;
    // What opening removed: an append that was interrupted and so was never acknowledged.
    this.truncated = Object.freeze({ at: opened.truncatedAt, bytes: opened.truncatedBytes });
  }

  // Publishes one record and returns it. `message` is { key, value, id }, each optional: the key chooses the
  // partition, and an id makes a retry return the record stored the first time; the same id with other
  // content is refused with 'conflict'.
  publish(topic, message = {}) {
    if (message === null || typeof message !== 'object') {
      throw new TypeError('dostoevsky: a message must be an object');
    }
    const { key = '', value = null, id = '' } = message;
    return native.publish(this.#store, text('topic', topic), text('key', key), bytes('value', value), text('id', id));
  }

  // The record at an offset: { topic, partition, offset, key, value, id, time }. `value` is a Buffer or null,
  // `time` is nanoseconds since the Unix epoch as a BigInt.
  read(topic, partition, offset) {
    return native.read(this.#store, text('topic', topic), whole('partition', partition), whole('offset', offset));
  }

  // Where a group stands in a partition: { next, state }.
  position(topic, partition, group) {
    return native.position(this.#store, text('topic', topic), whole('partition', partition), text('group', group));
  }

  // Moves a group past the record at `offset` and replaces its state.
  commit(topic, partition, group, offset, state = null) {
    whole('offset', offset);
    return this.commitBatch(topic, partition, group, offset, offset + 1, state);
  }

  // Moves a group from `offset` to `next` in one step and replaces its state.
  commitBatch(topic, partition, group, offset, next, state = null) {
    native.commit(
      this.#store,
      text('topic', topic),
      whole('partition', partition),
      text('group', group),
      whole('offset', offset),
      whole('next', next),
      bytes('state', state),
    );
  }

  // Closes the store. Every later call is refused with the code 'closed'; closing again does nothing.
  close() {
    native.close(this.#store);
  }
}

// Opens the store in `dir`, creating it when the directory holds none. `options` is
// { segmented, node, nodes, topics }: `topics` maps each topic to its number of partitions.
function open(dir, options = {}) {
  if (options === null || typeof options !== 'object') {
    throw new TypeError('dostoevsky: options must be an object');
  }
  const { segmented = false } = options;
  if (typeof segmented !== 'boolean') {
    throw new TypeError('dostoevsky: segmented must be a boolean');
  }
  return new Store(native.open(text('dir', dir), segmented, config(options)));
}

module.exports = { open, Store };

// Only in a library built with the `test-seam` feature: the engine's clock and random source, for tests that
// compare what two engines write.
if (typeof native.fixInputs === 'function') {
  module.exports.testSeam = {
    fixInputs(start, step, seed) {
      native.fixInputs(BigInt(start), BigInt(step), BigInt(seed));
    },
    advance(nanoseconds) {
      native.advance(BigInt(nanoseconds));
    },
  };
}
