// Many threads that compute, lock, write, read and sleep while signals rain on them. Nothing may get lost or stuck.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

enum { WORKERS = 8, ROUNDS = 30000 };
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t turn = PTHREAD_COND_INITIALIZER;
static long total, handled, whose;
static int ends[2], stop;
static __thread long own;

static void on(int signal) {
    int before = errno;
    own += signal;
    __atomic_add_fetch(&handled, 1, __ATOMIC_RELAXED);
    errno = before;
}

static void *work(void *arg) {
    long me = (long)arg, sum = 0;
    for (int i = 0; i < ROUNDS; i++) {
        uint64_t x = me * 1000003 + i, y = x; double d = x, e = x;
        for (int k = 0; k < 200; k++) { x = x * 6364136223846793005u + k; d = d * 0.999 + k; }
        for (int k = 0; k < 200; k++) { y = y * 6364136223846793005u + k; e = e * 0.999 + k; }
        if (x != y || memcmp(&d, &e, 8)) { printf("a register changed\n"); exit(1); }
        pthread_mutex_lock(&lock); total += i; pthread_mutex_unlock(&lock);
        sum += i;
        if (i % 50 == 0) { int64_t word = me << 32 | i; if (write(ends[1], &word, 8) != 8) { printf("write: %s\n", strerror(errno)); exit(1); } }
        if (i % 100 == 0) {
            // Each waits until it's its turn.
            pthread_mutex_lock(&lock);
            while (whose % WORKERS != me) pthread_cond_wait(&turn, &lock);
            whose++; pthread_cond_broadcast(&turn); pthread_mutex_unlock(&lock);
        }
        if (i % 1000 == 0) usleep(500);
    }
    return (void *)sum;
}

static void *collect(void *arg) {
    long *count = arg, last[WORKERS]; int64_t word;
    for (int i = 0; i < WORKERS; i++) last[i] = -50;
    for (;;) {
        long r = read(ends[0], &word, 8);
        if (r == 0) return 0;
        if (r != 8) { printf("read: %ld %s\n", r, strerror(errno)); exit(1); }
        long who = word >> 32, i = word & 0xffffffff;
        if (i != last[who] + 50) { printf("a word is missing\n"); exit(1); }
        last[who] = i; ++*count;
    }
}

static pthread_t threads[WORKERS + 1];
static void *throw(void *arg) {
    unsigned seed = (unsigned)(intptr_t)arg;
    sigset_t all; sigfillset(&all); pthread_sigmask(SIG_BLOCK, &all, 0);
    while (!__atomic_load_n(&stop, __ATOMIC_RELAXED)) {
        pthread_kill(threads[rand_r(&seed) % (WORKERS + 1)], rand_r(&seed) % 2 ? SIGUSR1 : SIGUSR2);
        if (rand_r(&seed) % 4 == 0) kill(getpid(), SIGUSR1);
        if (rand_r(&seed) % 8 == 0) usleep(50);
    }
    return 0;
}

int main(void) {
    struct sigaction a = {.sa_handler = on, .sa_flags = SA_RESTART};
    sigaction(SIGUSR1, &a, 0); sigaction(SIGUSR2, &a, 0); sigaction(SIGALRM, &a, 0);
    if (pipe(ends)) return 1;
    long count = 0;
    sigset_t set, old; sigemptyset(&set); sigaddset(&set, SIGUSR1); sigaddset(&set, SIGUSR2);
    pthread_sigmask(SIG_BLOCK, &set, &old);
    pthread_create(&threads[WORKERS], 0, collect, &count);
    for (long i = 0; i < WORKERS; i++) pthread_create(&threads[i], 0, work, (void *)i);
    for (int i = 0; i <= WORKERS; i++) pthread_kill(threads[i], SIGUSR2);
    pthread_sigmask(SIG_SETMASK, &old, 0);
    struct itimerval t = {{0, 300}, {0, 300}}; setitimer(ITIMER_REAL, &t, 0);
    pthread_t throwers[2];
    // The threads stay there until they're joined, which comes after the throwers are done.
    for (long i = 0; i < 2; i++) pthread_create(&throwers[i], 0, throw, (void *)(i + 1));
    // A signal ends this early, too.
    struct timespec now, end; clock_gettime(CLOCK_MONOTONIC, &end); end.tv_sec++;
    do { usleep(1000); clock_gettime(CLOCK_MONOTONIC, &now); } while (now.tv_sec < end.tv_sec || (now.tv_sec == end.tv_sec && now.tv_nsec < end.tv_nsec));
    __atomic_store_n(&stop, 1, __ATOMIC_RELAXED);
    for (int i = 0; i < 2; i++) pthread_join(throwers[i], 0);
    long sum = 0;
    for (int i = 0; i < WORKERS; i++) { void *result; pthread_join(threads[i], &result); sum += (long)result; }
    close(ends[1]); pthread_join(threads[WORKERS], 0);
    printf("total %ld, sum %ld, words %ld, many signals %d\n", total, sum, count, handled > 500);
}
