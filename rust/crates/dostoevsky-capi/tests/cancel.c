#include "dostoevsky.h"
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

struct read_call { uint64_t node; uint64_t cancel; dost_bytes topic; int32_t status; };
static void *waiting_read(void *arg) {
    struct read_call *call = arg;
    dost_record record;
    call->status = dost_node_read(call->node, call->cancel, call->topic, 0, 0, 1, &record);
    return NULL;
}

int main(void) {
    uint64_t id = 0;
    assert(dost_cancel_create(0) == DOST_INVALID);
    assert(dost_cancel_create(&id) == DOST_OK && id != 0);
    assert(dost_cancel_signal(id) == DOST_OK);
    assert(dost_cancel_signal(id) == DOST_OK);
    assert(dost_cancel_release(id) == DOST_OK);
    assert(dost_cancel_signal(id) == DOST_INVALID);
    assert(dost_cancel_release(id) == DOST_INVALID);
    const char *tmp = getenv("TMPDIR");
    assert(tmp != NULL);
    char dir[1024];
    int n = snprintf(dir, sizeof(dir), "%s/dost-capi-c-%ld", tmp, (long)getpid());
    assert(n > 0 && (size_t)n < sizeof(dir));
    const char *name = "a";
    const char *topic_name = "events";
    dost_bytes path = {(const uint8_t *)dir, strlen(dir)};
    dost_bytes node_name = {(const uint8_t *)name, strlen(name)};
    dost_topic topic = {{(const uint8_t *)topic_name, strlen(topic_name)}, 1};
    uint64_t node = 0;
    assert(dost_node_open(path, node_name, &topic, 1, &node) == DOST_OK);
    assert(node != 0);
    dost_record record;
    assert(dost_node_read(node, 0, topic.name, 0, 0, 0, &record) == DOST_EMPTY);
    uint64_t cancel = 0;
    assert(dost_cancel_create(&cancel) == DOST_OK);
    struct read_call call = {node, cancel, topic.name, -1};
    pthread_t reader;
    assert(pthread_create(&reader, NULL, waiting_read, &call) == 0);
    struct timespec delay = {0, 100000000};
    assert(nanosleep(&delay, NULL) == 0);
    assert(dost_cancel_signal(cancel) == DOST_OK);
    assert(pthread_join(reader, NULL) == 0);
    assert(call.status == DOST_CANCELLED);
    assert(dost_cancel_release(cancel) == DOST_OK);
    const uint8_t payload[] = {0, 42, 0};
    dost_bytes value = {payload, sizeof(payload)};
    dost_bytes empty = {NULL, 0};
    assert(dost_node_publish(node, 0, topic.name, empty, value, 1, empty, &record) == DOST_OK);
    assert(record.offset == 0 && record.value_present == 1);
    assert(record.value.len == sizeof(payload));
    assert(memcmp(record.value.data, payload, sizeof(payload)) == 0);
    assert(dost_record_free(&record) == DOST_OK);
    assert(dost_node_read(node, 0, topic.name, 0, 0, 0, &record) == DOST_OK);
    assert(record.value.len == sizeof(payload));
    assert(memcmp(record.value.data, payload, sizeof(payload)) == 0);
    assert(dost_record_free(&record) == DOST_OK);
    assert(dost_node_close(node) == DOST_OK);
    assert(dost_node_close(node) == DOST_INVALID);
    return 0;
}
