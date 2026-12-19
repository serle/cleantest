/* A C library with a lock and a thread of its own. Every call takes the lock and may call the
   program back under it; `cg_later` hands a callback to the library's thread, which runs it under
   the lock too, as a driver library runs a host function. */
#include <pthread.h>
#include <time.h>

typedef void (*cg_fn)(void *);

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t more = PTHREAD_COND_INITIALIZER;
static struct { cg_fn fn; void *arg; long after_ns; } queue[64];
static unsigned head, tail;
static int started;
static int held_twice;
static int inside;

static void *worker(void *unused) {
    (void)unused;
    for (;;) {
        pthread_mutex_lock(&lock);
        while (head == tail) pthread_cond_wait(&more, &lock);
        cg_fn fn = queue[head % 64].fn;
        void *arg = queue[head % 64].arg;
        long after = queue[head % 64].after_ns;
        head++;
        pthread_mutex_unlock(&lock);
        struct timespec ts = { after / 1000000000L, after % 1000000000L };
        nanosleep(&ts, 0);
        pthread_mutex_lock(&lock);
        fn(arg);
        pthread_mutex_unlock(&lock);
    }
    return 0;
}

/* Runs fn(arg) under the library's lock. */
int cg_step(cg_fn fn, void *arg) {
    if (__atomic_fetch_add(&inside, 1, __ATOMIC_SEQ_CST)) held_twice = 1;
    pthread_mutex_lock(&lock);
    fn(arg);
    pthread_mutex_unlock(&lock);
    __atomic_fetch_sub(&inside, 1, __ATOMIC_SEQ_CST);
    return 0;
}

/* Runs fn(arg) on the library's own thread, after_ns from now; 11 (EAGAIN) when its queue is full. */
int cg_later(cg_fn fn, void *arg, long after_ns) {
    pthread_mutex_lock(&lock);
    if (tail - head == 64) { pthread_mutex_unlock(&lock); return 11; }
    if (!started) {
        pthread_t t;
        started = 1;
        pthread_create(&t, 0, worker, 0);
        pthread_detach(t);
    }
    queue[tail % 64].fn = fn;
    queue[tail % 64].arg = arg;
    queue[tail % 64].after_ns = after_ns;
    tail++;
    pthread_cond_signal(&more);
    pthread_mutex_unlock(&lock);
    return 0;
}

/* Waits inside the library, as a synchronise call does. */
int cg_wait(long ns) {
    struct timespec ts = { ns / 1000000000L, ns % 1000000000L };
    nanosleep(&ts, 0);
    return 0;
}

/* Whether two threads were ever inside `cg_step` at once. */
int cg_crowded(void) { return held_twice; }
