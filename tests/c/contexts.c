// Contexts that take turns (makecontext and swapcontext), which musl has no code for. Linked with src/support.c.
#include <fenv.h>
#include <signal.h>
#include <stdio.h>
#include <ucontext.h>

static ucontext_t start, numbers, last;
static char first_stack[65536], second_stack[65536];

static void tell(const char *who) {
    sigset_t blocked;
    sigprocmask(SIG_BLOCK, NULL, &blocked);
    printf("%s: signal blocked %d, rounds up %d\n", who, sigismember(&blocked, SIGUSR1), fegetround() == FE_UPWARD);
}

static void many(int a, int b, int c, int d, int e, int f, int g, int h, int i) {
    printf("%d %d %d %d %d %d %d %d %d, stack is even %d\n", a, b, c, d, e, f, g, h, i, (size_t)__builtin_frame_address(0) % 16 == 0);
    tell("its own");
    swapcontext(&numbers, &start);
    tell("back again");
}

static void end(void) { puts("the last one"); }

int main(void) {
    sigset_t one;
    sigemptyset(&one), sigaddset(&one, SIGUSR1);
    // Both contexts keep the signals and the rounding that are in force here.
    sigprocmask(SIG_BLOCK, &one, NULL), fesetround(FE_UPWARD);
    getcontext(&numbers);
    numbers.uc_stack.ss_sp = first_stack, numbers.uc_stack.ss_size = sizeof first_stack, numbers.uc_link = &last;
    makecontext(&numbers, (void (*)(void))many, 9, 1, -2, 3, 4, 5, 6, 7, -8, 9);
    getcontext(&last);
    last.uc_stack.ss_sp = second_stack, last.uc_stack.ss_size = sizeof second_stack, last.uc_link = &start;
    makecontext(&last, end, 0);
    sigprocmask(SIG_UNBLOCK, &one, NULL), fesetround(FE_TONEAREST);

    swapcontext(&start, &numbers);
    tell("main");
    swapcontext(&start, &numbers);
    tell("main, after the last one");

    volatile int times = 0;
    ucontext_t again;
    getcontext(&again);
    if (times++ < 3) {
        printf("once more, %d\n", times);
        setcontext(&again);
    }
    // Nothing comes after this one, so the program ends with it.
    getcontext(&last);
    last.uc_stack.ss_sp = second_stack, last.uc_stack.ss_size = sizeof second_stack, last.uc_link = NULL;
    makecontext(&last, end, 0);
    fflush(stdout);
    setcontext(&last);
}
