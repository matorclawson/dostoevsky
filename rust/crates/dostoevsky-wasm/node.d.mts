import { Codec } from './index.mjs';

export { Codec };

/** The file DOSTOEVSKY_WASM names, or dostoevsky_wasm.wasm beside this file. */
export function modulePath(): string;

/** A Codec from the module's file, read and compiled at once. */
export function open(): Codec;
