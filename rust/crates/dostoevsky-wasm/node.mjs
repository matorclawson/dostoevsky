// For Node: a Codec from the module's file. The file is the one DOSTOEVSKY_WASM names, or dostoevsky_wasm.wasm
// beside this file, where the package carries it.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { Codec, instantiate } from './index.mjs';

export { Codec };

// Where the module's file is.
export function modulePath() {
  return process.env.DOSTOEVSKY_WASM || fileURLToPath(new URL('./dostoevsky_wasm.wasm', import.meta.url));
}

// A Codec from the module's file, read and compiled at once.
export function open() {
  return instantiate(readFileSync(modulePath()));
}
