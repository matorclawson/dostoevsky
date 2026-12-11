#!/usr/bin/env node
'use strict';

// A conformance driver over the addon: it reads the driver's request lines (cmd/dost-conform/README.md) on
// standard input, performs each through the JavaScript interface, and writes the reply the Go driver writes,
// byte for byte. scripts/differential.py runs it beside the Go driver. It answers the requests the addon has
// a call for: open, close, publish, read, position, commit_batch, fix_inputs and advance.

const fs = require('node:fs');
const dostoevsky = require('../index.js');

// A string as Go's encoding/json writes it: the HTML characters and the two line separators are escaped.
function goString(s) {
  let out = '"';
  for (const ch of s) {
    const c = ch.codePointAt(0);
    if (ch === '"') {
      out += '\\"';
    } else if (ch === '\\') {
      out += '\\\\';
    } else if (ch === '\b') {
      out += '\\b';
    } else if (ch === '\f') {
      out += '\\f';
    } else if (ch === '\n') {
      out += '\\n';
    } else if (ch === '\r') {
      out += '\\r';
    } else if (ch === '\t') {
      out += '\\t';
    } else if (c < 0x20 || ch === '<' || ch === '>' || ch === '&' || c === 0x2028 || c === 0x2029) {
      out += '\\u' + c.toString(16).padStart(4, '0');
    } else if (c >= 0xd800 && c <= 0xdfff) {
      out += '\\ufffd';
    } else {
      out += ch;
    }
  }
  return out + '"';
}

function goBytes(b) {
  return b === null ? 'null' : '"' + b.toString('base64') + '"';
}

function goRecord(r) {
  return (
    `{"topic":${goString(r.topic)},"partition":${r.partition},"offset":${r.offset},"key":${goString(r.key)},` +
    `"value":${goBytes(r.value)},"id":${goString(r.id)},"time":"${r.time}"}`
  );
}

class Refusal extends Error {
  constructor(message) {
    super(message);
    this.code = 'other';
  }
}

// A 64-bit number of the request, read from the line's own text: JSON.parse would round it.
function exact(line, name) {
  const found = new RegExp(`"${name}"\\s*:\\s*(-?[0-9]+)`).exec(line);
  return found ? BigInt(found[1]) : 0n;
}

function decoded(base64) {
  return base64 === undefined || base64 === null ? null : Buffer.from(base64, 'base64');
}

let store = null;

// Performs one request and returns its result as JSON text, or undefined for none.
function run(q, line) {
  if (q.op === 'fix_inputs') {
    if (store !== null) {
      throw new Refusal('driver: fix_inputs comes before anything is opened');
    }
    dostoevsky.testSeam.fixInputs(exact(line, 'start'), exact(line, 'step'), exact(line, 'seed'));
    return undefined;
  }
  if (q.op === 'advance') {
    dostoevsky.testSeam.advance(exact(line, 'nanoseconds'));
    return undefined;
  }
  if (q.op === 'open') {
    if (store !== null) {
      throw new Refusal('driver: a store is already open');
    }
    const options = { segmented: q.segmented ?? false, node: q.node ?? '' };
    if (q.nodes !== undefined && q.nodes !== null) {
      options.nodes = q.nodes;
    }
    if (q.topics !== undefined && q.topics !== null) {
      options.topics = q.topics;
    }
    store = dostoevsky.open(q.dir ?? '', options);
    return `{"truncated_at":${store.truncated.at},"truncated_bytes":${store.truncated.bytes}}`;
  }
  if (store === null) {
    throw new Refusal('driver: no store is open');
  }
  const topic = q.topic ?? '';
  const partition = q.partition ?? 0;
  switch (q.op) {
    case 'close': {
      const closing = store;
      store = null;
      closing.close();
      return undefined;
    }
    case 'publish':
      return goRecord(store.publish(topic, { key: q.key ?? '', value: decoded(q.value), id: q.id ?? '' }));
    case 'read':
      return goRecord(store.read(topic, partition, q.offset ?? 0));
    case 'position': {
      const at = store.position(topic, partition, q.group ?? '');
      return `{"next":${at.next},"state":${goBytes(at.state)}}`;
    }
    case 'commit_batch':
      store.commitBatch(topic, partition, q.group ?? '', q.offset ?? 0, q.next ?? 0, decoded(q.state));
      return undefined;
    default:
      throw new Refusal(`driver: the addon has no call for ${q.op}`);
  }
}

function answer(line) {
  try {
    const result = run(JSON.parse(line), line);
    return result === undefined ? '{"ok":true}' : `{"ok":true,"result":${result}}`;
  } catch (e) {
    const code = typeof e.code === 'string' ? e.code : 'other';
    const message = e.message ? `,"message":${goString(String(e.message))}` : '';
    return `{"ok":false,"error":${goString(code)}${message}}`;
  }
}

function write(text) {
  const bytes = Buffer.from(text, 'utf8');
  let done = 0;
  while (done < bytes.length) {
    done += fs.writeSync(1, bytes, done);
  }
}

// One request at a time, each answered before the next is read, until the input ends.
let pending = Buffer.alloc(0);
const chunk = Buffer.alloc(1 << 16);
for (;;) {
  const newline = pending.indexOf(0x0a);
  if (newline >= 0) {
    const line = pending.subarray(0, newline).toString('utf8');
    pending = pending.subarray(newline + 1);
    if (line.trim() !== '') {
      write(answer(line) + '\n');
    }
    continue;
  }
  let got = 0;
  try {
    got = fs.readSync(0, chunk, 0, chunk.length, null);
  } catch (e) {
    if (e.code !== 'EOF') {
      throw e;
    }
  }
  if (got === 0) {
    break;
  }
  pending = Buffer.concat([pending, chunk.subarray(0, got)]);
}
if (pending.toString('utf8').trim() !== '') {
  write(answer(pending.toString('utf8')) + '\n');
}
if (store !== null) {
  store.close();
}
