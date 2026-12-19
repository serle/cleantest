/* ctquote: see ctquote.h. */
#include "ctquote.h"

#include <errno.h>
#include <stdlib.h>
#include <string.h>

struct cq_book {
    int n;
    int64_t strike[CQ_CAPACITY];
    int64_t bid[CQ_CAPACITY];
    int64_t ask[CQ_CAPACITY];
};

int cq_version(void) { return 3; }

cq_book *cq_open(const char *name) {
    if (name == NULL) {
        errno = EINVAL;
        return NULL;
    }
    cq_book *b = calloc(1, sizeof *b);
    if (b == NULL) {
        errno = ENOMEM;
    }
    return b;
}

static int find(const cq_book *b, int64_t strike) {
    for (int i = 0; i < b->n; i++) {
        if (b->strike[i] == strike) {
            return i;
        }
    }
    return -1;
}

int cq_post(cq_book *b, int64_t strike, int64_t bid, int64_t ask) {
    if (b == NULL || bid > ask) {
        return EINVAL;
    }
    int i = find(b, strike);
    if (i < 0) {
        if (b->n == CQ_CAPACITY) {
            return EAGAIN;
        }
        i = b->n++;
        b->strike[i] = strike;
    }
    b->bid[i] = bid;
    b->ask[i] = ask;
    return 0;
}

int cq_mid(const cq_book *b, int64_t strike, int64_t *mid) {
    if (b == NULL || mid == NULL) {
        return -EINVAL;
    }
    int i = find(b, strike);
    if (i < 0) {
        return -ENOENT;
    }
    *mid = (b->bid[i] + b->ask[i]) / 2;
    return 0;
}

int cq_count(const cq_book *b) { return b == NULL ? 0 : b->n; }

int cq_reset(cq_book *b) {
    if (b == NULL) {
        return EINVAL;
    }
    memset(b, 0, sizeof *b);
    return 0;
}

void cq_close(cq_book *b) { free(b); }
