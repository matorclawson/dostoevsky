/** Bytes a Codec takes: a Uint8Array (a Node Buffer is one), any other view of bytes, or an ArrayBuffer. */
export type Bytes = Uint8Array | ArrayBufferView | ArrayBuffer;

export type FrameRead =
  | { verdict: 'ok'; type: number; /** The whole frame with its header: the next frame starts there. */ size: number; body: Uint8Array }
  | { verdict: 'short' | 'header' | 'checksum' | 'invalid'; message: string };

export type WireFrame =
  | { verdict: 'ok'; /** The frame encoded again from what was decoded: the same bytes. */ frame: Uint8Array }
  | { verdict: 'protocol' | 'toolong' }
  | { verdict: 'refuse'; /** The error code a server answers this well-formed request with. */ code: number };

/** The module behind plain functions. Used by one caller at a time; every value returned is the caller's own. */
export class Codec {
  constructor(instance: WebAssembly.Instance);
  /** CRC-32C of the bytes, continued from `crc` (0 at the start). */
  crc32c(data: Bytes, crc?: number): number;
  base64Encode(data: Bytes): string;
  /** null for text the engine's decoder refuses. */
  base64Decode(text: string | Bytes): Uint8Array | null;
  /** Throws a RangeError for a type outside 0 to 255 and for a body longer than a frame holds. */
  frameAppend(type: number, body: Bytes): Uint8Array;
  frameRead(data: Bytes): FrameRead;
  wireHeader(data: Bytes): 'ok' | 'protocol' | 'toolong';
  wireRequest(data: Bytes): WireFrame;
  wireReply(data: Bytes): WireFrame;
}

/** At once, from the module's bytes or a compiled module. Not on a browser's main thread: use `load` there. */
export function instantiate(source: Bytes | WebAssembly.Module): Codec;

/** From the module's bytes, a compiled module, or a Response (or a promise of one) of type application/wasm. */
export function load(source: Bytes | WebAssembly.Module | Response | Promise<Response>): Promise<Codec>;
