#ifndef DOSTOEVSKY_H
#define DOSTOEVSKY_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* This interface is under construction and is not a released ABI. */
enum dost_status {
    DOST_OK = 0, DOST_INVALID = 1, DOST_PANIC = 2, DOST_OTHER = 3, DOST_CLOSED = 4,
    DOST_JOURNAL_FULL = 5, DOST_LIMIT = 6, DOST_OWNER = 7, DOST_CONFLICT = 8,
    DOST_EXPIRED = 9, DOST_EMPTY = 10, DOST_CORRUPT_LOG = 11, DOST_INCOMPLETE_BACKUP = 12,
    DOST_BACKUP_NOT_DURABLE = 13, DOST_UPGRADE_REQUIRED = 14, DOST_SEGMENTED_JOURNAL = 15,
    DOST_LATER_FRAMES = 16, DOST_NOT_REPAIRABLE = 17, DOST_EXISTS = 18,
    DOST_START_CONFLICT = 19, DOST_STALE = 20, DOST_MISSING = 21
};
typedef struct { const uint8_t *data; size_t len; } dost_bytes;
typedef struct { dost_bytes name; int64_t partitions; } dost_topic;
/* All input ranges must be readable and stable until the call returns. Node and topic
   names are UTF-8. A null topics pointer with count zero requests engine defaults. */
int32_t dost_node_open(dost_bytes directory, dost_bytes node_name,
                       const dost_topic *topics, size_t count, uint64_t *out);
/* Close consumes the ID. Calls that retained it before close remain memory-safe. */
int32_t dost_node_close(uint64_t id);
/* A zero cancellation ID means an uncancellable background context in engine calls. */
int32_t dost_cancel_create(uint64_t *out);
int32_t dost_cancel_signal(uint64_t id);
/* Release cancels outstanding operations; IDs are never reused in this process. */
int32_t dost_cancel_release(uint64_t id);
#ifdef __cplusplus
}
#endif
#endif
