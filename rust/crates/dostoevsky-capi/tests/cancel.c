#include "dostoevsky.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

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
    assert(dost_node_close(node) == DOST_OK);
    assert(dost_node_close(node) == DOST_INVALID);
    return 0;
}
