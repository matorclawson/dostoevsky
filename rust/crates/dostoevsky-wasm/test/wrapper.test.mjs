// The wrapper (index.mjs, node.mjs) against the vectors the Go engine wrote (rust/testdata): every row that
// vectors.test.js gives to the module's raw exports is given here to a Codec, and what comes back must be Go's
// bytes and Go's verdict. DOSTOEVSKY_WASM names the module; `make wasm-test` builds it and sets that.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { Codec, instantiate, load } from '../index.mjs';
import { modulePath, open } from '../node.mjs';

const TESTDATA = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..', 'testdata');
const built = process.env.DOSTOEVSKY_WASM;
assert.ok(built, 'DOSTOEVSKY_WASM must name the built module');
const moduleBytes = fs.readFileSync(built);
const codec = instantiate(moduleBytes);

function unhex(field) {
  assert.match(field, /^-([0-9a-f]{2})*-$/);
  return Buffer.from(field.slice(1, -1), 'hex');
}

function hex(bytes) {
  return `-${Buffer.from(bytes).toString('hex')}-`;
}

function rows(file) {
  const lines = fs.readFileSync(path.join(TESTDATA, file), 'utf8').split('\n');
  return lines.filter((line) => line !== '' && !line.startsWith('#')).map((line) => line.split(' '));
}

function wireVerdict(got) {
  return got.verdict === 'refuse' ? `refuse:${got.code}` : got.verdict;
}

test('CRC-32C, whole and continued, as Go computes it', () => {
  let seen = 0;
  for (const f of rows('crc32c-go.txt')) {
    const bytes = unhex(f[0]);
    const cut = Number(f[2]);
    assert.equal(String(codec.crc32c(bytes)), f[1]);
    assert.equal(String(codec.crc32c(bytes.subarray(cut), codec.crc32c(bytes.subarray(0, cut)))), f[3]);
    seen++;
  }
  assert.equal(seen, 300);
});

test('base64 as Go decodes it, from bytes and from a string', () => {
  let accepted = 0;
  let refused = 0;
  for (const f of rows('base64-go.txt')) {
    const text = unhex(f[0]);
    const got = codec.base64Decode(text);
    if (f[1] === 'ok') {
      assert.ok(got instanceof Uint8Array, f[0]);
      assert.equal(hex(got), f[2], f[0]);
      assert.equal(codec.base64Encode(got), Buffer.from(got).toString('base64'));
      accepted++;
    } else {
      assert.equal(got, null, f[0]);
      refused++;
    }
    // The same text as a string, where it is text: a row of ASCII.
    if (text.every((c) => c < 0x80)) {
      const again = codec.base64Decode(text.toString('latin1'));
      assert.deepEqual(again === null ? null : hex(again), got === null ? null : hex(got), f[0]);
    }
  }
  assert.equal(accepted + refused, 2162);
  assert.ok(accepted > 300 && refused > 500, `${accepted} accepted, ${refused} refused`);
});

test('frames are written and read as Go writes and reads them', () => {
  const seen = { A: 0, R: 0 };
  const verdicts = {};
  for (const f of rows('frame3-go.txt')) {
    if (f[0] === 'A') {
      const body = unhex(f[2]);
      const frame = codec.frameAppend(Number(f[1]), body);
      assert.equal(hex(frame), f[3]);
      const read = codec.frameRead(frame);
      assert.deepEqual(
        { ...read, body: hex(read.body) },
        { verdict: 'ok', type: Number(f[1]), size: frame.length, body: f[2] },
      );
      seen.A++;
    } else if (f[0] === 'R') {
      const bytes = unhex(f[1]);
      const read = codec.frameRead(bytes);
      const ok = read.verdict === 'ok';
      const words = ok ? '--' : hex(Buffer.from(read.message, 'utf8'));
      const line = `R ${f[1]} ${read.verdict} ${ok ? read.type : 0} ${ok ? read.size : 0} ${words}`;
      assert.equal(line, f.join(' '));
      if (ok) {
        assert.deepEqual(Buffer.from(read.body), bytes.subarray(14, read.size));
      } else {
        assert.deepEqual(Object.keys(read), ['verdict', 'message']);
      }
      verdicts[read.verdict] = (verdicts[read.verdict] ?? 0) + 1;
      seen.R++;
    }
  }
  assert.deepEqual(seen, { A: 30, R: 1936 });
  for (const verdict of ['ok', 'short', 'header', 'checksum', 'invalid']) {
    assert.ok(verdicts[verdict] > 0, `no row with the verdict ${verdict}`);
  }
});

test('wire frames get the verdict of the Go codec, and an accepted one encodes to the bytes received', () => {
  const seen = { H: 0, Q: 0, P: 0 };
  const accepted = { Q: 0, P: 0 };
  for (const f of rows('wire-go.txt')) {
    if (f[0] === 'H') {
      assert.equal(codec.wireHeader(unhex(f[1])), f[2], f[1]);
    } else if (f[0] === 'Q' || f[0] === 'P') {
      const bytes = unhex(f[1]);
      const got = f[0] === 'Q' ? codec.wireRequest(bytes) : codec.wireReply(bytes);
      assert.equal(wireVerdict(got), f[2], f[1]);
      if (f[2] === 'ok') {
        assert.deepEqual(Buffer.from(got.frame), bytes, f[1]);
        accepted[f[0]]++;
      } else {
        assert.equal(got.frame, undefined);
      }
    } else {
      continue;
    }
    seen[f[0]]++;
  }
  assert.deepEqual(seen, { H: 1297, Q: 2562, P: 2562 });
  assert.ok(accepted.Q > 100 && accepted.P > 100, `${accepted.Q} requests and ${accepted.P} replies accepted`);
});

test('what a call returns is the caller\'s own, and stays as it was after later calls', () => {
  const first = codec.frameAppend(3, Buffer.from('first'));
  const kept = Buffer.from(first);
  const read = codec.frameRead(first);
  // Later calls, one of them large enough to make the module's memory grow.
  codec.base64Encode(new Uint8Array(4 << 20));
  codec.frameAppend(4, Buffer.from('second'));
  assert.deepEqual(Buffer.from(first), kept);
  assert.equal(Buffer.from(read.body).toString(), 'first');
  assert.equal(codec.crc32c(new Uint8Array(0)), 0);
  assert.equal(codec.base64Encode(new Uint8Array(0)), '');
  assert.deepEqual(codec.base64Decode(''), new Uint8Array(0));
});

test('bytes are taken in every form, and nothing else is', () => {
  const data = Uint8Array.from([1, 2, 3, 4, 5, 6, 7, 8]);
  const want = codec.crc32c(data.subarray(2, 6));
  assert.equal(codec.crc32c(Buffer.from([3, 4, 5, 6])), want);
  assert.equal(codec.crc32c(new DataView(data.buffer, 2, 4)), want);
  assert.equal(codec.crc32c(data.buffer.slice(2, 6)), want);
  assert.equal(codec.crc32c(new Uint16Array(data.buffer, 2, 2)), want);

  for (const other of [undefined, null, 7, 'text', [1, 2], {}]) {
    assert.throws(() => codec.crc32c(other), TypeError);
    assert.throws(() => codec.frameRead(other), TypeError);
    assert.throws(() => codec.wireRequest(other), TypeError);
  }
  assert.throws(() => codec.base64Decode(7), TypeError);
  for (const crc of [-1, 0.5, 2 ** 32, '0', NaN]) {
    assert.throws(() => codec.crc32c(data, crc), RangeError);
  }
  for (const type of [-1, 256, 1.5, '1', NaN]) {
    assert.throws(() => codec.frameAppend(type, data), RangeError);
  }
  // A refusal leaves the codec usable.
  assert.equal(codec.crc32c(data.subarray(2, 6)), want);
});

test('a codec is made from bytes, from a compiled module and from a response, and by the Node helper', async () => {
  const want = codec.crc32c(Buffer.from('dostoevsky'));
  const compiled = new WebAssembly.Module(moduleBytes);
  assert.deepEqual(WebAssembly.Module.imports(compiled), []);

  const made = [
    instantiate(compiled),
    instantiate(new Uint8Array(moduleBytes)),
    await load(moduleBytes),
    await load(compiled),
    await load(new Response(moduleBytes, { headers: { 'content-type': 'application/wasm' } })),
    await load(Promise.resolve(new Response(moduleBytes, { headers: { 'content-type': 'application/wasm' } }))),
    open(),
  ];
  for (const one of made) {
    assert.ok(one instanceof Codec);
    assert.equal(one.crc32c(Buffer.from('dostoevsky')), want);
  }
  assert.equal(modulePath(), built);

  assert.throws(() => new Codec({}), TypeError);
  assert.throws(() => new Codec({ exports: { memory: null } }), TypeError);
  assert.throws(() => instantiate('not bytes'), TypeError);
  await assert.rejects(load(Buffer.from('not a module')), WebAssembly.CompileError);
});

test('the wrapper needs nothing of Node: index.mjs imports nothing', () => {
  const source = fs.readFileSync(new URL('../index.mjs', import.meta.url), 'utf8');
  assert.equal(/^\s*import\s/m.test(source), false, 'index.mjs has an import');
  assert.equal(/\brequire\(|\bprocess\.|\bBuffer\b|node:/.test(source), false, 'index.mjs names something of Node');
});
