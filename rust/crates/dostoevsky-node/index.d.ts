/// <reference types="node" />

/** What an engine refusal is thrown as: `code` is the engine's name for it, `other` when it has none. */
export interface EngineError extends Error {
  code:
    | 'journal_full'
    | 'limit'
    | 'invalid'
    | 'owner'
    | 'closed'
    | 'conflict'
    | 'expired'
    | 'empty'
    | 'corrupt_log'
    | 'incomplete_backup'
    | 'backup_not_durable'
    | 'upgrade_required'
    | 'segmented_journal'
    | 'later_frames'
    | 'not_repairable'
    | 'exists'
    | 'other';
}

export interface Options {
  /** The segmented format instead of the single journal. */
  segmented?: boolean;
  /** This node's name. */
  node?: string;
  /** Every node's name. */
  nodes?: string[];
  /** Each topic's number of partitions. */
  topics?: Record<string, number>;
}

export interface Message {
  /** Chooses the partition. */
  key?: string;
  /** A string is stored as its UTF-8 bytes; null is no value, which the legacy journal keeps apart from an empty one. */
  value?: Buffer | Uint8Array | string | null;
  /** Makes a retry return the record stored the first time; with other content it is refused with `conflict`. */
  id?: string;
}

export interface StoredRecord {
  topic: string;
  partition: number;
  offset: number;
  key: string;
  value: Buffer | null;
  id: string;
  /** Nanoseconds since the Unix epoch. */
  time: bigint;
}

export interface Position {
  next: number;
  state: Buffer | null;
}

export class Store {
  private constructor();
  /** What opening removed: an append that was interrupted and so was never acknowledged. */
  readonly truncated: { readonly at: number; readonly bytes: number };
  publish(topic: string, message?: Message): StoredRecord;
  read(topic: string, partition: number, offset: number): StoredRecord;
  position(topic: string, partition: number, group: string): Position;
  commit(topic: string, partition: number, group: string, offset: number, state?: Buffer | Uint8Array | string | null): void;
  commitBatch(
    topic: string,
    partition: number,
    group: string,
    offset: number,
    next: number,
    state?: Buffer | Uint8Array | string | null,
  ): void;
  close(): void;
}

/**
 * A string with half of a surrogate pair is refused with a `TypeError` in every argument, here and in the
 * methods of `Store`: it has no UTF-8 form.
 */
export function open(dir: string, options?: Options): Store;

/** Only in a library built with the `test-seam` feature. */
export const testSeam:
  | undefined
  | {
      fixInputs(start: bigint | number, step: bigint | number, seed: bigint | number): void;
      advance(nanoseconds: bigint | number): void;
    };
