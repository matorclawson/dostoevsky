'use strict';

// The WebAssembly module against the vectors the Go engine wrote (rust/testdata): every row is given to the
// module's exports, and what comes back must be the bytes and the verdict Go gave.
// DOSTOEVSKY_WASM names the module; `make wasm-test` builds it and sets that.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');

const TESTDATA = path.join(__dirname, '..', '..', '..', 'testdata');
const built = process.env.DOSTOEVSKY_WASM;
assert.ok(built, 'DOSTOEVSKY_WASM must name the built module');

const compiled = new WebAssembly.Module(fs.readFileSync(built));
const instance = new WebAssembly.Instance(compiled, {});
const wasm = instance.exports;

// Gives bytes to an export and returns what it returned and what it answered with.
function call(name, bytes, ...before) {
  const room = wasm.dost_alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, room, bytes.length).set(bytes);
  const returned = wasm[name](...before, room, bytes.length);
  wasm.dost_free(room, bytes.length);
  const answered = Buffer.from(new Uint8Array(wasm.memory.buffer, wasm.dost_result_ptr(), wasm.dost_result_len()));
  return { returned: returned === undefined ? undefined : returned >>> 0, answered };
}

// A field of a row: hex between two hyphens.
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

const FRAME_VERDICTS = ['ok', 'short', 'header', 'checksum', 'invalid', 'limit'];

function wireVerdict(status) {
  return status < 256 ? ['ok', 'protocol', 'toolong'][status] : `refuse:${status - 256}`;
}

test('the module has no imports and exports its memory', () => {
  assert.deepEqual(WebAssembly.Module.imports(compiled), []);
  assert.ok(wasm.memory instanceof WebAssembly.Memory);
});

test('CRC-32C, whole and continued, as Go computes it', () => {
  let seen = 0;
  for (const f of rows('crc32c-go.txt')) {
    const bytes = unhex(f[0]);
    const cut = Number(f[2]);
    assert.equal(String(call('dost_crc32c', bytes, 0).returned), f[1]);
    const first = call('dost_crc32c', bytes.subarray(0, cut), 0).returned;
    assert.equal(String(call('dost_crc32c', bytes.subarray(cut), first).returned), f[3]);
    seen++;
  }
  assert.equal(seen, 300);
});

test('base64 text decodes to the bytes Go decodes, and is refused where Go refuses', () => {
  let accepted = 0;
  let refused = 0;
  for (const f of rows('base64-go.txt')) {
    const text = unhex(f[0]);
    const got = call('dost_base64_decode', text);
    if (f[1] === 'ok') {
      assert.equal(got.returned, 1, f[0]);
      assert.equal(hex(got.answered), f[2], f[0]);
      // Encoded again it decodes to the same bytes.
      const again = call('dost_base64_encode', got.answered).answered;
      assert.equal(again.toString('latin1'), got.answered.toString('base64'));
      accepted++;
    } else {
      assert.equal(f[1], 'err');
      assert.equal(got.returned, 0, f[0]);
      assert.equal(got.answered.length, 0);
      refused++;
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
      // A type, a body, and the frame Go wrote around it.
      const wrote = call('dost_frame3_append', unhex(f[2]), Number(f[1]));
      assert.equal(wrote.returned, 0);
      assert.equal(hex(wrote.answered), f[3]);
      const read = call('dost_frame3_read', wrote.answered);
      assert.equal(read.returned, 0);
      assert.equal(hex(read.answered), f[2]);
      assert.deepEqual([wasm.dost_frame3_type(), wasm.dost_frame3_size()], [Number(f[1]), wrote.answered.length]);
      seen.A++;
    } else if (f[0] === 'R') {
      // Bytes, Go's verdict on them, the frame's type and size, and the words of the error.
      const bytes = unhex(f[1]);
      const read = call('dost_frame3_read', bytes);
      const verdict = FRAME_VERDICTS[read.returned];
      const words = verdict === 'ok' ? '--' : hex(read.answered);
      const line = `R ${f[1]} ${verdict} ${wasm.dost_frame3_type()} ${wasm.dost_frame3_size()} ${words}`;
      assert.equal(line, f.join(' '));
      if (verdict === 'ok') {
        // The body is the bytes between the header and the frame's end.
        assert.deepEqual(read.answered, bytes.subarray(14, wasm.dost_frame3_size()));
      }
      verdicts[verdict] = (verdicts[verdict] ?? 0) + 1;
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
    const bytes = f[0] === 'H' || f[0] === 'Q' || f[0] === 'P' ? unhex(f[1]) : null;
    if (f[0] === 'H') {
      assert.equal(wireVerdict(call('dost_wire_header', bytes).returned), f[2], f[1]);
    } else if (f[0] === 'Q' || f[0] === 'P') {
      const got = call(f[0] === 'Q' ? 'dost_wire_request' : 'dost_wire_reply', bytes);
      assert.equal(wireVerdict(got.returned), f[2], f[1]);
      if (f[2] === 'ok') {
        assert.deepEqual(got.answered, bytes, f[1]);
        accepted[f[0]]++;
      } else {
        assert.equal(got.answered.length, 0);
      }
    } else {
      continue;
    }
    seen[f[0]]++;
  }
  assert.deepEqual(seen, { H: 1297, Q: 2562, P: 2562 });
  assert.ok(accepted.Q > 100 && accepted.P > 100, `${accepted.Q} requests and ${accepted.P} replies accepted`);
});
