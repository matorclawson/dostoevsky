#include "dostoevsky.h"
#include <assert.h>
#include <stdint.h>

int main(void) {
    uint64_t id = 0;
    assert(dost_cancel_create(0) == DOST_INVALID);
    assert(dost_cancel_create(&id) == DOST_OK && id != 0);
    assert(dost_cancel_signal(id) == DOST_OK);
    assert(dost_cancel_signal(id) == DOST_OK);
    assert(dost_cancel_release(id) == DOST_OK);
    assert(dost_cancel_signal(id) == DOST_INVALID);
    assert(dost_cancel_release(id) == DOST_INVALID);
    return 0;
}
