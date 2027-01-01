// fork: a copy of the whole program goes on by itself, and shares only what Linux says.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <semaphore.h>
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/timerfd.h>
#include <sys/wait.h>
#include <unistd.h>

static void ended(const char *what, pid_t child) {
    int status = -1;
    while (waitpid(child, &status, 0) < 0 && errno == EINTR);
    if (WIFEXITED(status)) printf("%s: exited with %d\n", what, WEXITSTATUS(status));
    else printf("%s: ended by signal %d\n", what, WTERMSIG(status));
    fflush(stdout);
}
#define CHILD(what, ...) do { fflush(stdout); pid_t child = fork(); if (!child) { __VA_ARGS__ } if (child < 0) printf("fork: %s\n", strerror(errno)); ended(what, child); } while (0)

static int number = 1;
static _Thread_local int own = 10;
static double floating = 1.5;
static volatile sig_atomic_t heard;
static void hear(int signal) { heard = signal; }
static void at_end(void) { printf("at the end %d\n", number); }

static atomic_int stop, rounds;
static void *busy(void *unused) {
    (void)unused;
    while (!stop) { void *some = malloc(1000 + rounds % 5000); memset(some, 1, 1000); free(some); rounds++; }
    return 0;
}
static void *fork_in_thread(void *unused) {
    (void)unused;
    own = 77;
    pid_t child = fork();
    if (!child) _exit(own + (getpid() == gettid()));
    ended("from another thread", child);
    return 0;
}

static int count(int depth) { // 2^depth processes, each adds what its children say
    int all = 1;
    pid_t children[10];
    for (int i = 0; i < depth; i++) { children[i] = fork(); if (!children[i]) _exit(count(depth - 1 - i)); }
    // A child has those of its parent in the list too, but can't wait for them.
    for (int i = 0; i < depth; i++) { int status; if (waitpid(children[i], &status, 0) == children[i]) all += WEXITSTATUS(status); }
    return all;
}

int main(void) {
    atexit(at_end);
    int local = 5;
    char *heap = malloc(3 << 20);
    for (int i = 0; i < 3 << 20; i++) heap[i] = i * 7;
    pid_t parent = getpid();

    CHILD("a copy", {
        long sum = 0;
        for (int i = 0; i < 3 << 20; i++) sum += heap[i];
        printf("number %d, own %d, local %d, floating %g, sum %ld, heap %d\n", number, own, local, floating, sum, heap[12345]);
        printf("another process %d, parent %d\n", getpid() != parent, getppid() == parent);
        number = 2, own = 20, local = 6, heap[12345] = 1;
        char *more = malloc(5 << 20);
        memset(more, 3, 5 << 20), free(heap);
        exit(more[5 << 19]);
    });
    printf("number %d, own %d, local %d, heap %d\n", number, own, local, heap[12345]);
    printf("not yet shown, ");
    pid_t child = fork();
    if (!child) { printf("child's half\n"); fflush(stdout); _exit(0); }
    waitpid(child, 0, 0), printf("parent's half\n");

    // Shared and private memory
    struct { atomic_int number; sem_t ping, pong; pthread_mutex_t lock; pthread_cond_t news; int turn; } *shared = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    int *private = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    sem_init(&shared->ping, 1, 0), sem_init(&shared->pong, 1, 0);
    pthread_mutexattr_t for_all;
    pthread_mutexattr_init(&for_all), pthread_mutexattr_setpshared(&for_all, PTHREAD_PROCESS_SHARED), pthread_mutex_init(&shared->lock, &for_all);
    pthread_condattr_t news_for_all;
    pthread_condattr_init(&news_for_all), pthread_condattr_setpshared(&news_for_all, PTHREAD_PROCESS_SHARED), pthread_cond_init(&shared->news, &news_for_all);
    *private = 3;
    fflush(stdout);
    child = fork();
    if (!child) {
        *private = 4;
        for (int i = 0; i < 100; i++) { sem_wait(&shared->ping); shared->number += i; sem_post(&shared->pong); }
        sem_wait(&shared->ping);
        for (int i = 0; i < 20000; i++) { pthread_mutex_lock(&shared->lock); shared->turn++; pthread_mutex_unlock(&shared->lock); }
        pthread_mutex_lock(&shared->lock), shared->number = -1, pthread_cond_signal(&shared->news), pthread_mutex_unlock(&shared->lock);
        _exit(*private);
    }
    int seen = 0;
    for (int i = 0; i < 100; i++) { sem_post(&shared->ping); sem_wait(&shared->pong); seen = shared->number; }
    // Only now may the other one change the number for good.
    sem_post(&shared->ping);
    for (int i = 0; i < 20000; i++) { pthread_mutex_lock(&shared->lock); shared->turn++; pthread_mutex_unlock(&shared->lock); }
    pthread_mutex_lock(&shared->lock);
    while (shared->number != -1) pthread_cond_wait(&shared->news, &shared->lock);
    pthread_mutex_unlock(&shared->lock);
    ended("shared memory", child), printf("by turns %d, both %d, private %d\n", seen, shared->turn, *private);

    int file = open("data", O_CREAT | O_TRUNC | O_RDWR, 0644);
    for (int i = 0; i < 30000; i++) { char byte = i; write(file, &byte, 1); if (i == 9) i = 29000; }
    ftruncate(file, 12000), pwrite(file, "hello", 5, 9000);
    char *of_file = mmap(0, 12000, PROT_READ | PROT_WRITE, MAP_PRIVATE, file, 0), *with_all = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0), *rest = mmap(0, 100, PROT_READ, MAP_PRIVATE, file, 8192);
    of_file[1] = 'x', with_all[3] = 'y';
    CHILD("files in memory", printf("%d %c %c %.5s %.5s\n", of_file[0], of_file[1], with_all[3], of_file + 9000, rest + 808); of_file[1] = 'z', with_all[3] = 'w'; _exit(0););
    char byte;
    pread(file, &byte, 1, 3), printf("%c %c %c\n", of_file[1], with_all[3], byte);
    char *closed = mmap(0, 8192, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    mprotect(closed, 4096, PROT_READ | PROT_WRITE), closed[5] = 9, mprotect(closed, 4096, PROT_NONE);
    CHILD("memory with other rights", mprotect(closed, 4096, PROT_READ); _exit(closed[5]););
    CHILD("still no access", closed[5000] = 1; _exit(0););

    // Open files and waiting
    int pipes[2], pair[2], timer = timerfd_create(CLOCK_MONOTONIC, 0), epoll = epoll_create1(0);
    pipe(pipes), socketpair(AF_UNIX, SOCK_DGRAM, 0, pair);
    struct itimerspec soon = {.it_value = {.tv_nsec = 30000000}};
    timerfd_settime(timer, 0, &soon, 0);
    struct epoll_event event = {.events = EPOLLIN, .data.u32 = 7};
    epoll_ctl(epoll, EPOLL_CTL_ADD, pipes[0], &event);
    fflush(stdout);
    child = fork();
    if (!child) {
        struct epoll_event got;
        uint64_t times;
        char text[20] = {0};
        int ready = epoll_wait(epoll, &got, 1, 5000);
        read(pipes[0], text, 20), read(timer, &times, 8);
        printf("epoll %d %u, pipe %s, timer %d\n", ready, got.data.u32, text, (int)times), fflush(stdout);
        send(pair[1], "one", 3, 0), send(pair[1], "three", 5, 0);
        _exit(0);
    }
    write(pipes[1], "through", 7);
    char text[20] = {0};
    int first = recv(pair[0], text, 20, 0), second = recv(pair[0], text + 10, 10, 0);
    ended("open files", child), printf("%d %s %d %s\n", first, text, second, text + 10);
    close(pipes[1]), close(pair[1]);
    printf("end of the pipe: %zd\n", read(pipes[0], text, 20));

    // Signals
    signal(SIGUSR1, hear);
    pipe(pipes), fflush(stdout);
    child = fork();
    if (!child) { close(pipes[0]); write(pipes[1], "r", 1); while (!heard) pause(); _exit(heard); }
    read(pipes[0], text, 1), kill(child, SIGUSR1), ended("the same handlers", child), printf("heard here %d\n", heard);
    CHILD("to the parent", kill(getppid(), SIGUSR1); _exit(0););
    while (!heard) usleep(1000);
    printf("heard %d\n", heard), heard = 0;
    sigset_t blocked, waiting;
    sigemptyset(&blocked), sigaddset(&blocked, SIGUSR1), sigprocmask(SIG_BLOCK, &blocked, 0), raise(SIGUSR1);
    CHILD("waiting signals aren't for it", sigpending(&waiting); _exit(sigismember(&waiting, SIGUSR1)););
    sigprocmask(SIG_UNBLOCK, &blocked, 0), printf("heard %d\n", heard);
    alarm(100);
    CHILD("nor is the alarm", _exit(alarm(0)););
    printf("the alarm is still there %d\n", alarm(0) > 90);
    CHILD("crash", abort(););

    // Many at once, and from everywhere
    CHILD("sixteen processes", _exit(count(4)););
    pthread_t threads[3], forker;
    for (int i = 0; i < 2; i++) pthread_create(&threads[i], 0, busy, 0);
    while (rounds < 1000) sched_yield();
    for (int i = 0; i < 5; i++) CHILD("while others are busy", { void *some = malloc(100000); int before = rounds; usleep(3000); _exit(some && before == rounds ? 31 : 1); });
    pthread_create(&forker, 0, fork_in_thread, 0), pthread_join(forker, 0);
    stop = 1;
    for (int i = 0; i < 2; i++) pthread_join(threads[i], 0);
    CHILD("threads in the child", { pthread_create(&threads[2], 0, busy, 0); stop = 1; pthread_join(threads[2], 0); _exit(6); });
    CHILD("another program", execl("/bin/sh", "sh", "-c", "exit 9", (char *)0); _exit(1););
    size_t large = 300 << 20;
    char *all = malloc(large);
    memset(all, 1, large);
    CHILD("much memory", { size_t sum = 0; for (size_t i = 0; i < large; i += 4096) sum += all[i]; _exit(sum == large / 4096 ? 50 : 1); });
    printf("no children left: %d\n", waitpid(-1, 0, 0) < 0 && errno == ECHILD);
    return 0;
}
