#ifndef DOSTOEVSKY_H
#define DOSTOEVSKY_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* This interface is under construction and is not a released ABI. */
enum dost_status { DOST_OK = 0, DOST_INVALID = 1, DOST_PANIC = 2 };
/* A zero cancellation ID means an uncancellable background context in engine calls. */
int32_t dost_cancel_create(uint64_t *out);
int32_t dost_cancel_signal(uint64_t id);
/* Release cancels outstanding operations; IDs are never reused in this process. */
int32_t dost_cancel_release(uint64_t id);
#ifdef __cplusplus
}
#endif
#endif
