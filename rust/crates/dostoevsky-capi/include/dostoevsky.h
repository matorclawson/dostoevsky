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
    DOST_START_CONFLICT = 19, DOST_STALE = 20, DOST_MISSING = 21, DOST_CANCELLED = 22
};
typedef struct { const uint8_t *data; size_t len; } dost_bytes;
typedef struct { dost_bytes name; int64_t partitions; } dost_topic;
typedef struct { uint8_t *data; size_t len; } dost_owned;
typedef struct {
    dost_owned topic; int64_t partition; int64_t offset; dost_owned key;
    dost_owned value; uint8_t value_present; dost_owned id; int64_t time_ns;
} dost_record;
typedef struct { int64_t next; dost_owned state; uint8_t state_present; } dost_position;
typedef struct { dost_record *records; size_t len; int64_t next; } dost_page;
typedef struct { dost_bytes topic; int64_t partition; int64_t offset; } dost_floor;
/* Every output pointer must refer to valid, aligned writable storage. Output slots
   for owned values must not contain a live owned value: free it before reuse.
   On DOST_OK, the relevant output is initialized; on failure it is untouched
   and must not be read or freed as a newly returned value. Returned allocations
   remain valid after node close. Never modify or duplicate an owning value before
   its matching free, and free each successful owned result exactly once. */
/* Copy the last engine error detail on the same native thread before any other ABI call.
   Free the returned standalone buffer exactly once with dost_owned_free. A language
   runtime that can switch threads must call the operation and copy detail in one shim. */
int32_t dost_error_copy(dost_owned *out);
int32_t dost_owned_free(dost_owned *buffer);
/* All input ranges must be readable and stable until the call returns. Node and topic
   names are UTF-8. A null topics pointer with count zero supplies a nil topic map. */
int32_t dost_node_open(dost_bytes directory, dost_bytes node_name,
                       const dost_topic *topics, size_t count, uint64_t *out);
/* Close consumes the ID. Calls that retained it before close remain memory-safe. */
int32_t dost_node_close(uint64_t id);
/* On success `out` receives owned buffers, including a distinct nil/empty value flag.
   Copy needed data and free the unmodified record once. Do not copy its ownership. */
int32_t dost_node_publish(uint64_t id, uint64_t cancel_id, dost_bytes topic, dost_bytes key,
                          dost_bytes value, uint8_t value_present, dost_bytes message_id,
                          dost_record *out);
int32_t dost_node_read(uint64_t id, uint64_t cancel_id, dost_bytes topic,
                       int64_t partition, int64_t offset, uint8_t wait, dost_record *out);
int32_t dost_record_free(dost_record *record);
/* A page owns every record it contains. Its records and their buffers are borrowed
   until page free; do not free them separately or retain them after freeing the page. */
int32_t dost_node_read_batch(uint64_t id, uint64_t cancel_id, dost_bytes topic, int64_t partition,
                             int64_t offset, int64_t records, int64_t byte_limit, uint8_t wait, dost_page *out);
int32_t dost_page_free(dost_page *page);
int32_t dost_node_retain(uint64_t id, uint64_t cancel_id, const dost_floor *floors, size_t count);
int32_t dost_node_position(uint64_t id, uint64_t cancel_id, dost_bytes topic,
                           int64_t partition, dost_bytes group, dost_position *out);
/* On success position owns its state buffer; free the unmodified position once. */
int32_t dost_position_free(dost_position *position);
int32_t dost_node_commit_batch(uint64_t id, uint64_t cancel_id, dost_bytes topic,
                               int64_t partition, dost_bytes group, int64_t offset, int64_t next,
                               dost_bytes state, uint8_t state_present);
int32_t dost_node_commit(uint64_t id, uint64_t cancel_id, dost_bytes topic, int64_t partition,
                         dost_bytes group, int64_t offset, dost_bytes state, uint8_t state_present);
/* A zero cancellation ID means an uncancellable background context in engine calls. */
int32_t dost_cancel_create(uint64_t *out);
int32_t dost_cancel_signal(uint64_t id);
/* Release cancels outstanding operations; IDs are never reused in this process. */
int32_t dost_cancel_release(uint64_t id);
#ifdef __cplusplus
}
#endif
#endif
