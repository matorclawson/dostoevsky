#include "dostoevsky.h"
#include <assert.h>
#include <stdint.h>
#include <string.h>

static dost_bytes text(const char *s) { return (dost_bytes){(const uint8_t *)s, strlen(s)}; }
int main(int argc, char **argv) {
    assert(argc == 2);
    dost_topic topic = {text("events"), 1};
    uint64_t node = 0;
    assert(dost_node_open(text(argv[1]), text("a"), &topic, 1, &node) == DOST_OK);
    dost_record record;
    assert(dost_node_read(node, 0, topic.name, 0, 0, 0, &record) == DOST_OK);
    const uint8_t first[] = {0, 'g', 0};
    assert(record.offset == 0 && record.value_present == 1 && record.value.len == sizeof(first));
    assert(memcmp(record.value.data, first, sizeof(first)) == 0);
    assert(dost_record_free(&record) == DOST_OK);
    const uint8_t state_data[] = {0, 's', 0};
    dost_bytes state = {state_data, sizeof(state_data)};
    assert(dost_node_commit(node, 0, topic.name, 0, text("workers"), 0, state, 1) == DOST_OK);
    assert(dost_node_commit(node, 0, topic.name, 0, text("workers"), 0, state, 1) == DOST_CONFLICT);
    const uint8_t second[] = {0, 'c', 0};
    dost_bytes value = {second, sizeof(second)};
    assert(dost_node_publish(node, 0, topic.name, text(""), value, 1, text("c-id"), &record) == DOST_OK);
    assert(record.offset == 1 && record.value_present == 1 && record.value.len == sizeof(second));
    assert(memcmp(record.value.data, second, sizeof(second)) == 0);
    assert(dost_record_free(&record) == DOST_OK);
    dost_page page;
    assert(dost_node_read_batch(node, 0, topic.name, 0, 0, 10, 1024, 0, &page) == DOST_OK);
    assert(page.len == 2 && page.next == 2);
    assert(dost_page_free(&page) == DOST_OK);
    dost_floor floor = {topic.name, 0, 1};
    assert(dost_node_retain(node, 0, &floor, 1) == DOST_OK);
    assert(dost_node_read(node, 0, topic.name, 0, 0, 0, &record) == DOST_EXPIRED);
    assert(dost_node_close(node) == DOST_OK);
    return 0;
}
