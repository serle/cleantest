/* ctquote: a tiny quote book for equity index options, cleantest's third-party fixture library.
 *
 * A book holds the best bid and ask of up to CQ_CAPACITY strikes, prices in cents. Every entry
 * reports failure the way its comment says; the fixture's catalogue rows copy these comments.
 */
#ifndef CTQUOTE_H
#define CTQUOTE_H

#include <stdint.h>

#define CQ_CAPACITY 8

typedef struct cq_book cq_book;

/* The library's version, 3. Never fails. */
int cq_version(void);

/* A new, empty book. NULL on failure, with errno: ENOMEM (no memory), EINVAL (name is NULL). */
cq_book *cq_open(const char *name);

/* Posts a strike's bid and ask. Returns 0, or the errno value itself: EAGAIN (the book holds
 * CQ_CAPACITY strikes and this is a new one), EINVAL (bid > ask, or book is NULL). */
int cq_post(cq_book *book, int64_t strike, int64_t bid, int64_t ask);

/* Writes a strike's mid price to *mid. Returns 0, or the errno value negated: -ENOENT (no
 * quote for the strike), -EINVAL (book or mid is NULL). */
int cq_mid(const cq_book *book, int64_t strike, int64_t *mid);

/* The number of strikes the book holds. Never fails. */
int cq_count(const cq_book *book);

/* Removes every quote. Returns 0, or EINVAL (book is NULL). */
int cq_reset(cq_book *book);

/* Frees the book. Never fails. */
void cq_close(cq_book *book);

#endif
