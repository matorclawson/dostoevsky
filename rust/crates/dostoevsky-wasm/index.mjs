// The WebAssembly module of the frame format and the wire codec, behind plain functions.
//
// The module's own exports take addresses in its memory. A Codec does the rest: it asks the module for room,
// copies the caller's bytes in, calls, gives the room back and copies the answer out, so every value a caller
// gets is its own and stays valid. Nothing here needs Node: the file imports nothing and runs in a browser, in a
// worker and in Node alike. For Node, `./node.mjs` beside this file reads the module from disk.
//
// A Codec is used by one caller at a time, as the module is: its calls are synchronous and share one result.

const FRAME_VERDICTS = ['ok', 'short', 'header', 'checksum', 'invalid', 'limit'];
const WIRE_VERDICTS = ['ok', 'protocol', 'toolong'];

const EXPORTS = [
  'memory',
  'dost_alloc',
  'dost_free',
  'dost_result_ptr',
  'dost_result_len',
  'dost_crc32c',
  'dost_base64_encode',
  'dost_base64_decode',
  'dost_frame3_append',
  'dost_frame3_read',
  'dost_frame3_type',
  'dost_frame3_size',
  'dost_wire_header',
  'dost_wire_request',
  'dost_wire_reply',
];

// The caller's bytes as a Uint8Array over the same memory: a Uint8Array or a subclass of it, any other typed
// array or DataView, or an ArrayBuffer.
function bytes(name, v) {
  if (v instanceof Uint8Array) {
    return v;
  }
  if (ArrayBuffer.isView(v)) {
    return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  }
  if (v instanceof ArrayBuffer) {
    return new Uint8Array(v);
  }
  throw new TypeError(`dostoevsky-wasm: ${name} must be a Uint8Array, another view of bytes or an ArrayBuffer`);
}

export class Codec {
  #wasm;

  // Takes an instance of the module. `instantiate` and `load` below make one.
  constructor(instance) {
    const wasm = instance?.exports;
    for (const name of EXPORTS) {
      if (wasm === undefined || wasm === null || !(name in wasm)) {
        throw new TypeError(`dostoevsky-wasm: not an instance of the module: it has no export ${name}`);
      }
    }
    this.#wasm = wasm;
  }

  // Gives bytes to an export and returns what it returned, as a number without a sign, and a copy of what it
  // answered with. The room is given back even when the call traps.
  #call(name, given, ...before) {
    const wasm = this.#wasm;
    const room = wasm.dost_alloc(given.length);
    let returned;
    try {
      // A view made now: the memory may have grown, and a view from before a growth points nowhere.
      new Uint8Array(wasm.memory.buffer, room, given.length).set(given);
      returned = wasm[name](...before, room, given.length);
    } finally {
      wasm.dost_free(room, given.length);
    }
    const answered = new Uint8Array(wasm.memory.buffer, wasm.dost_result_ptr(), wasm.dost_result_len()).slice();
    return { returned: returned === undefined ? undefined : returned >>> 0, answered };
  }

  // CRC-32C (Castagnoli) of the bytes, continued from `crc`: 0 at the start, or the value of an earlier call.
  crc32c(data, crc = 0) {
    if (!Number.isInteger(crc) || crc < 0 || crc > 0xffffffff) {
      throw new RangeError('dostoevsky-wasm: crc must be a whole number of 32 bits without a sign');
    }
    return this.#call('dost_crc32c', bytes('data', data), crc).returned;
  }

  // The bytes as base64 text, with padding, as the journal writes it.
  base64Encode(data) {
    const { answered } = this.#call('dost_base64_encode', bytes('data', data));
    return ascii(answered);
  }

  // The bytes base64 text stands for, or null for text the engine's decoder refuses. The text is a string, or
  // its bytes.
  base64Decode(text) {
    const given = typeof text === 'string' ? new TextEncoder().encode(text) : bytes('text', text);
    const { returned, answered } = this.#call('dost_base64_decode', given);
    return returned === 1 ? answered : null;
  }

  // One frame of the given type (0 to 255) around a body. Throws a RangeError for a body longer than a frame
  // holds.
  frameAppend(type, body) {
    if (!Number.isInteger(type) || type < 0 || type > 255) {
      throw new RangeError('dostoevsky-wasm: a frame type is a whole number from 0 to 255');
    }
    const { returned, answered } = this.#call('dost_frame3_append', bytes('body', body), type);
    if (returned !== 0) {
      throw new RangeError(`dostoevsky-wasm: ${ascii(answered)}`);
    }
    return answered;
  }

  // The frame at the start of the bytes: { verdict: 'ok', type, size, body }, where `size` is the whole frame
  // with its header, so the next frame starts there; or { verdict, message } with the verdict 'short' (the bytes
  // end inside the frame), 'header' (the header's check fails), 'checksum' (the body's check fails) or 'invalid'
  // (a header no frame may have).
  frameRead(data) {
    const { returned, answered } = this.#call('dost_frame3_read', bytes('data', data));
    const verdict = FRAME_VERDICTS[returned] ?? 'invalid';
    if (verdict !== 'ok') {
      return { verdict, message: ascii(answered) };
    }
    return { verdict, type: this.#wasm.dost_frame3_type() >>> 0, size: this.#wasm.dost_frame3_size() >>> 0, body: answered };
  }

  // The verdict on a wire frame's header, its first ten bytes: 'ok', 'protocol' or 'toolong'.
  wireHeader(data) {
    return WIRE_VERDICTS[this.#call('dost_wire_header', bytes('data', data)).returned] ?? 'protocol';
  }

  // One whole frame from a client: { verdict: 'ok', frame } with the frame encoded again from what was decoded,
  // which is the same bytes; { verdict: 'protocol' } or { verdict: 'toolong' }; or { verdict: 'refuse', code }
  // for a well-formed request the server answers with that error code.
  wireRequest(data) {
    return this.#wire('dost_wire_request', data);
  }

  // One whole frame from a server, as wireRequest takes one from a client.
  wireReply(data) {
    return this.#wire('dost_wire_reply', data);
  }

  #wire(name, data) {
    const { returned, answered } = this.#call(name, bytes('data', data));
    if (returned >= 256) {
      return { verdict: 'refuse', code: returned - 256 };
    }
    const verdict = WIRE_VERDICTS[returned] ?? 'protocol';
    return verdict === 'ok' ? { verdict, frame: answered } : { verdict };
  }
}

// Text the module answers with is ASCII or UTF-8 words of an error.
function ascii(answered) {
  return new TextDecoder().decode(answered);
}

// A Codec from the module's bytes or from a compiled WebAssembly.Module, at once. A browser's main thread
// refuses to compile a module of this size at once: use `load` there.
export function instantiate(source) {
  const compiled = source instanceof WebAssembly.Module ? source : new WebAssembly.Module(bytes('the module', source));
  return new Codec(new WebAssembly.Instance(compiled, {}));
}

// A Codec from the module's bytes, a compiled WebAssembly.Module, or a Response (or a promise of one) that
// carries the module with the type application/wasm, as `fetch` gives it.
export async function load(source) {
  const from = await source;
  if (from instanceof WebAssembly.Module) {
    return new Codec(await WebAssembly.instantiate(from, {}));
  }
  if (typeof Response === 'function' && from instanceof Response) {
    return new Codec((await WebAssembly.instantiateStreaming(from, {})).instance);
  }
  return new Codec((await WebAssembly.instantiate(bytes('the module', from), {})).instance);
}
