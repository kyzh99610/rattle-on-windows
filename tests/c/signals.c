// Signal handlers in every place where Linux runs them. Prints the same there and on rattle-win.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <semaphore.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

static volatile sig_atomic_t count, last, depth, deepest;
static volatile int code, value;
static void *volatile where;
static pid_t volatile sender;

static void on(int signal) { count++; last = signal; }
static void on_info(int signal, siginfo_t *info, void *context) {
    (void)context;
    count++; last = signal; code = info->si_code; value = info->si_value.sival_int; where = info->si_addr; sender = info->si_pid;
}
static void install(int signal, void (*run)(int), int flags) {
    struct sigaction a = {.sa_handler = run, .sa_flags = flags};
    if (sigaction(signal, &a, 0)) abort();
}
static void install_info(int signal, void (*run)(int, siginfo_t *, void *), int flags) {
    struct sigaction a = {.sa_sigaction = run, .sa_flags = flags | SA_SIGINFO};
    if (sigaction(signal, &a, 0)) abort();
}
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void after(int ms) { struct itimerval t = {{0, 0}, {ms / 1000, ms % 1000 * 1000}}; setitimer(ITIMER_REAL, &t, 0); }
#define SAY(...) (printf(__VA_ARGS__), fflush(stdout))

// 1. To itself, with what it says about the sender.
static void direct(void) {
    install_info(SIGUSR1, on_info, 0);
    raise(SIGUSR1);
    SAY("raise: count %d, code %d, from me %d\n", count, code, sender == getpid());
    kill(getpid(), SIGUSR1);
    SAY("kill: count %d, code %d, from me %d\n", count, code, sender == getpid());
    sigqueue(getpid(), SIGUSR1, (union sigval){.sival_int = 4711});
    SAY("sigqueue: count %d, code %d, value %d\n", count, code, value);
}

// 2. Blocked ones wait, old ones once and new ones each time, and the lowest comes first.
static int order[16], orders;
static void note(int signal) { if (orders < 16) order[orders++] = signal; }
static void blocked(void) {
    sigset_t set, old;
    sigemptyset(&set);
    int all[] = {SIGUSR1, SIGUSR2, SIGRTMIN, SIGRTMIN + 1};
    for (int i = 0; i < 4; i++) { sigaddset(&set, all[i]); install(all[i], note, 0); }
    sigprocmask(SIG_BLOCK, &set, &old);
    for (int i = 3; i >= 0; i--) { raise(all[i]); raise(all[i]); }
    sigset_t waits;
    sigpending(&waits);
    SAY("pending: %d %d %d, ran %d\n", sigismember(&waits, SIGUSR1), sigismember(&waits, SIGRTMIN), sigismember(&waits, SIGTERM), orders);
    sigprocmask(SIG_SETMASK, &old, 0);
    SAY("ran %d:", orders);
    for (int i = 0; i < orders; i++) SAY(" %d", order[i] >= SIGRTMIN ? 100 + order[i] - SIGRTMIN : order[i]);
    SAY("\n");
}

// 3. A handler blocks its own signal unless it says otherwise, and can block others.
static void nested(int signal) { depth++; if (depth > deepest) deepest = depth; if (++count < 3) raise(signal); depth--; }
static void nesting(void) {
    install(SIGUSR1, nested, 0); deepest = depth = count = 0; raise(SIGUSR1);
    SAY("nested: deepest %d, count %d\n", deepest, count);
    install(SIGUSR1, nested, SA_NODEFER); deepest = depth = count = 0; raise(SIGUSR1);
    SAY("with SA_NODEFER: deepest %d, count %d\n", deepest, count);
    install(SIGUSR1, on, SA_RESETHAND); raise(SIGUSR1);
    struct sigaction a; sigaction(SIGUSR1, 0, &a);
    SAY("SA_RESETHAND: default again %d\n", a.sa_handler == SIG_DFL);
}

// 4. In the middle of a computation, whose registers all have to stay as they are.
static void disturb(int signal) {
    volatile double x[8]; volatile uint64_t y[64];
    for (int i = 0; i < 8; i++) x[i] = signal * 1.5 + i;
    for (int i = 0; i < 64; i++) y[i] = ~(uint64_t)i * signal;
    count += x[0] > 0 && y[0];
}
static void computing(void) {
    install(SIGALRM, disturb, 0);
    count = 0;
    struct itimerval t = {{0, 500}, {0, 500}};
    setitimer(ITIMER_REAL, &t, 0);
    uint64_t a = 1, b = 2, c = 3, d = 5, rounds = 0;
    double x = 0.5, y = 1.25, z = 3;
    while (count < 300) {
        for (int i = 0; i < 1000; i++) {
            a = a * 6364136223846793005u + 1442695040888963407u; b ^= a >> 7; c += b * d; d = d << 9 | d >> 55;
            x = x * 1.0000001 + 0.1; y += x * 0.5; z = z * 0.999 + y * 1e-9;
        }
        rounds++;
    }
    struct itimerval off = {0}; setitimer(ITIMER_REAL, &off, 0);
    uint64_t a2 = 1, b2 = 2, c2 = 3, d2 = 5;
    double x2 = 0.5, y2 = 1.25, z2 = 3;
    for (uint64_t r = 0; r < rounds; r++) for (int i = 0; i < 1000; i++) {
        a2 = a2 * 6364136223846793005u + 1442695040888963407u; b2 ^= a2 >> 7; c2 += b2 * d2; d2 = d2 << 9 | d2 >> 55;
        x2 = x2 * 1.0000001 + 0.1; y2 += x2 * 0.5; z2 = z2 * 0.999 + y2 * 1e-9;
    }
    SAY("computing: same %d\n", a == a2 && b == b2 && c == c2 && d == d2 && !memcmp(&x, &x2, 8) && !memcmp(&y, &y2, 8) && !memcmp(&z, &z2, 8));
}

// 5. Calls that wait.
static int ends[2];
static void *write_later(void *ms) { usleep((intptr_t)ms * 1000); if (write(ends[1], "x", 1) != 1) abort(); return 0; }
static void waiting(void) {
    char byte; struct timespec second = {1, 0}, left;
    install(SIGALRM, on, 0); count = 0;
    if (pipe(ends)) abort();
    double start = now();
    after(20); int r = read(ends[0], &byte, 1); SAY("read: %d %d\n", r, r < 0 ? errno : 0);
    after(20); r = nanosleep(&second, &left); SAY("nanosleep: %d %d, left %d\n", r, errno, left.tv_sec == 0 && left.tv_nsec > 500000000);
    struct pollfd p = {ends[0], POLLIN, 0};
    after(20); r = poll(&p, 1, 1000); SAY("poll: %d %d\n", r, errno);
    fd_set set; FD_ZERO(&set); FD_SET(ends[0], &set); struct timeval limit = {1, 0};
    after(20); r = select(ends[0] + 1, &set, 0, 0, &limit); SAY("select: %d %d\n", r, errno);
    after(20); r = pause(); SAY("pause: %d %d\n", r, errno);
    int s[2]; if (socketpair(AF_UNIX, SOCK_STREAM, 0, s)) abort();
    after(20); r = recv(s[0], &byte, 1, 0); SAY("recv: %d %d\n", r, errno);
    sem_t sem; sem_init(&sem, 0, 0);
    after(20); r = sem_wait(&sem); SAY("sem_wait: %d %d\n", r, errno);
    sigset_t other; sigemptyset(&other); sigaddset(&other, SIGUSR2);
    after(20); r = syscall(SYS_rt_sigtimedwait, &other, 0, 0, 8); SAY("rt_sigtimedwait: %d %d\n", r, errno); // musl's own function tries again
    SAY("count %d, in time %d\n", count, now() - start < 1);

    // These start again, and finish once there is something.
    install(SIGALRM, on, SA_RESTART); count = 0;
    pthread_t t; sigset_t alarm, before; sigemptyset(&alarm); sigaddset(&alarm, SIGALRM);
    pthread_sigmask(SIG_BLOCK, &alarm, &before);
    pthread_create(&t, 0, write_later, (void *)60);
    pthread_sigmask(SIG_SETMASK, &before, 0);
    after(20); r = read(ends[0], &byte, 1); SAY("read with SA_RESTART: %d %c, count %d\n", r, byte, count);
    pthread_join(t, 0);
    after(20); r = poll(&p, 1, 1000); SAY("poll with SA_RESTART: %d %d\n", r, errno);
    after(20); r = nanosleep(&second, 0); SAY("nanosleep with SA_RESTART: %d %d\n", r, errno);
    close(ends[0]); close(ends[1]); close(s[0]); close(s[1]);
}

// 6. Another mask only while it waits.
static void masks(void) {
    sigset_t set, old, none, now_set;
    sigemptyset(&set); sigemptyset(&none); sigaddset(&set, SIGUSR1); sigaddset(&set, SIGUSR2);
    install(SIGUSR1, on, 0); install(SIGUSR2, on, 0);
    sigprocmask(SIG_BLOCK, &set, &old); count = 0;
    raise(SIGUSR1); SAY("before sigsuspend: %d\n", count);
    int r = sigsuspend(&none); sigprocmask(SIG_SETMASK, 0, &now_set);
    SAY("sigsuspend: %d %d, count %d, blocked again %d\n", r, errno, count, sigismember(&now_set, SIGUSR1));
    raise(SIGUSR2); struct pollfd p = {-1, 0, 0}; struct timespec limit = {1, 0};
    r = ppoll(&p, 1, &limit, &none); SAY("ppoll: %d %d, count %d\n", r, errno, count);
    raise(SIGUSR2); r = pselect(0, 0, 0, 0, &limit, &none); SAY("pselect: %d %d, count %d\n", r, errno, count);
    sigprocmask(SIG_SETMASK, &old, 0);
}

// 7. Faults, on a stack of their own, and jumping out of the handler.
static sigjmp_buf back;
static char own_stack[65536];
static volatile int on_own;
static void on_fault(int signal, siginfo_t *info, void *context) {
    (void)context; char here; on_own = &here >= own_stack && &here < own_stack + sizeof own_stack;
    last = signal; code = info->si_code; where = info->si_addr;
    siglongjmp(back, 1);
}
static void skip(int signal, siginfo_t *info, void *context) {
    (void)signal; (void)info; ucontext_t *u = context; u->uc_mcontext.gregs[REG_RIP] += 2; u->uc_mcontext.gregs[REG_RBX] = 77; count++;
}
static void faults(void) {
    stack_t stack = {.ss_sp = own_stack, .ss_size = sizeof own_stack}, old;
    sigaltstack(&stack, 0); sigaltstack(0, &old); SAY("sigaltstack: %d %zu\n", old.ss_flags, old.ss_size);
    install_info(SIGSEGV, on_fault, SA_ONSTACK); install_info(SIGFPE, on_fault, 0); install_info(SIGILL, on_fault, 0); install_info(SIGTRAP, on_fault, 0);
    if (!sigsetjmp(back, 1)) *(volatile int *)16 = 1;
    SAY("bad address: signal %d, code %d, at %p, on its own stack %d\n", last, code, where, on_own);
    char *page = mmap(0, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (!sigsetjmp(back, 1)) page[5] = 1;
    SAY("no right to write: signal %d, code %d, there %d\n", last, code, where == page + 5);
    if (!sigsetjmp(back, 1)) { int top = 1, rest = 0, zero = 0; __asm__ volatile("idivl %2" : "+a"(top), "+d"(rest) : "r"(zero)); }
    SAY("division: signal %d, code %d, on its own stack %d\n", last, code, on_own);
    if (!sigsetjmp(back, 1)) __asm__ volatile("ud2");
    SAY("ud2: signal %d, code %d\n", last, code);
    if (!sigsetjmp(back, 1)) __asm__ volatile("int3");
    SAY("int3: signal %d, code %d\n", last, code);
    install_info(SIGILL, skip, 0); count = 0;
    uint64_t changed = 5; __asm__ volatile("ud2" : "+b"(changed));
    SAY("changed by the handler: %d, count %d\n", (int)changed, count);
}

// 8. Threads: to one of them, and to whoever lets it through.
static pthread_t ran_on; static sem_t ready, done;
static void on_thread(int signal) { (void)signal; ran_on = pthread_self(); count++; }
static void *busy(void *arg) { volatile int *stop = arg; sem_post(&ready); while (!*stop) {} return 0; }
static void *sleeper(void *arg) { (void)arg; sem_post(&ready); int r = usleep(5000000); int e = errno; sem_post(&done); return (void *)(intptr_t)(r ? e : 0); }
static void *canceled(void *arg) { (void)arg; sem_post(&ready); char c; if (read(ends[0], &c, 1)) {} return 0; }
static void threads(void) {
    install(SIGUSR1, on_thread, 0); sem_init(&ready, 0, 0); sem_init(&done, 0, 0);
    pthread_t t; volatile int stop = 0; count = 0;
    pthread_create(&t, 0, busy, (void *)&stop); sem_wait(&ready);
    pthread_kill(t, SIGUSR1); while (!count) usleep(1000);
    SAY("to a busy thread: ran there %d\n", pthread_equal(ran_on, t) != 0);
    sigset_t set, old; sigemptyset(&set); sigaddset(&set, SIGUSR1); count = 0;
    pthread_sigmask(SIG_BLOCK, &set, &old); kill(getpid(), SIGUSR1); while (!count) usleep(1000);
    SAY("to the process: ran on the other %d\n", pthread_equal(ran_on, t) != 0);
    pthread_sigmask(SIG_SETMASK, &old, 0); stop = 1; pthread_join(t, 0);
    void *result; pthread_create(&t, 0, sleeper, 0); sem_wait(&ready); usleep(20000);
    pthread_kill(t, SIGUSR1); pthread_join(t, &result); SAY("to a sleeping thread: it got %d\n", (int)(intptr_t)result);
    if (pipe(ends)) abort();
    pthread_create(&t, 0, canceled, 0); sem_wait(&ready); usleep(20000);
    pthread_cancel(t); pthread_join(t, &result); SAY("pthread_cancel: %d\n", result == PTHREAD_CANCELED);
    close(ends[0]); close(ends[1]);
}

// 9. Timers.
static void timers(void) {
    install_info(SIGRTMIN + 2, on_info, 0); count = 0;
    struct sigevent e = {.sigev_notify = SIGEV_SIGNAL, .sigev_signo = SIGRTMIN + 2, .sigev_value = {.sival_int = 99}};
    timer_t timer; struct itimerspec t = {{0, 2000000}, {0, 2000000}}, off = {{0, 0}, {0, 0}}, left;
    int r = timer_create(CLOCK_MONOTONIC, &e, &timer); r |= timer_settime(timer, 0, &t, 0);
    while (count < 10) pause();
    timer_settime(timer, 0, &off, &left); timer_delete(timer);
    SAY("timer_create: %d, code %d, value %d, every %ld\n", r, code, value, left.it_interval.tv_nsec);
    alarm(100); SAY("alarm: %u left\n", alarm(0));
    install(SIGVTALRM, on, 0); count = 0;
    struct itimerval v = {{0, 0}, {0, 30000}}; clock_t start = clock(); setitimer(ITIMER_VIRTUAL, &v, 0);
    while (!count) {}
    double used = (double)(clock() - start) / CLOCKS_PER_SEC; SAY("ITIMER_VIRTUAL: signal %d, not early %d, not late %d\n", last, used > 0.01, used < 0.3);
}

int main(void) {
    direct(); blocked(); nesting(); computing(); waiting(); masks(); faults(); threads(); timers();
    signal(SIGPIPE, SIG_IGN); if (pipe(ends)) abort(); close(ends[0]);
    int r = write(ends[1], "x", 1); SAY("SIGPIPE ignored: %d %d\n", r, errno);
    signal(SIGPIPE, on); count = 0; r = write(ends[1], "x", 1); SAY("SIGPIPE handled: %d %d, count %d\n", r, errno, count);
    SAY("now TERM\n"); signal(SIGTERM, SIG_DFL); raise(SIGTERM); SAY("never\n");
}
