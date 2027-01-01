// Starting other programs: what the parent and the child see of each other. Runs itself as the other program.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
static char *self;

static void say(const char *what, long value) { printf("%s: %ld\n", what, value); fflush(stdout); }

static void ended(const char *what, int status) {
    if (WIFEXITED(status)) printf("%s: exited with %d\n", what, WEXITSTATUS(status));
    else if (WIFSIGNALED(status)) printf("%s: ended by signal %d\n", what, WTERMSIG(status));
    else printf("%s: status %x\n", what, status);
    fflush(stdout);
}

static pid_t start(posix_spawn_file_actions_t *actions, posix_spawnattr_t *how, char **args) {
    pid_t child = -1;
    int error = posix_spawn(&child, self, actions, how, args, environ);
    if (error) printf("posix_spawn: %s\n", strerror(error));
    return child;
}

static int finish(pid_t child) {
    int status = -1;
    pid_t got;
    while ((got = waitpid(child, &status, 0)) < 0 && errno == EINTR);
    if (got != child) printf("waitpid: %s\n", strerror(errno));
    return status;
}

static volatile sig_atomic_t children, last_code, last_status, last_was_right;
static pid_t expected;
static void on_child(int signal, siginfo_t *info, void *context) {
    (void)signal, (void)context;
    children++;
    last_code = info->si_code, last_status = info->si_status, last_was_right = info->si_pid == expected;
}

static volatile sig_atomic_t heard;
static void hear(int signal) { heard = signal; }

// What it does as the other program
static int other(int count, char **args) {
    char *what = args[1];
    if (!strcmp(what, "status")) return atoi(args[2]);
    if (!strcmp(what, "args")) {
        for (int i = 2; i < count; i++) printf("[%s]", args[i]);
        printf(" %s %s\n", getenv("FRUIT") ? getenv("FRUIT") : "none", getenv("PATH") ? "path" : "no path");
        return 0;
    }
    if (!strcmp(what, "copy")) {
        char buffer[5000];
        ssize_t size;
        while ((size = read(0, buffer, sizeof buffer)) > 0) for (ssize_t at = 0; at < size;) {
            ssize_t done = write(1, buffer + at, size - at);
            if (done < 0) return 9;
            at += done;
        }
        return size < 0 ? 8 : 0;
    }
    if (!strcmp(what, "length")) {
        char buffer[5000];
        long all = 0;
        ssize_t size;
        while ((size = read(0, buffer, sizeof buffer)) > 0) all += size;
        printf("%ld bytes\n", all);
        return 0;
    }
    if (!strcmp(what, "is open")) return fcntl(atoi(args[2]), F_GETFD) >= 0;
    if (!strcmp(what, "folder")) {
        char folder[4096];
        puts(strrchr(getcwd(folder, sizeof folder), '/') + 1);
        return 0;
    }
    if (!strcmp(what, "talk")) {
        char text[100];
        int in = atoi(args[2]);
        ssize_t size = recv(in, text, sizeof text, 0);
        send(in, "answer to ", 10, MSG_MORE);
        send(in, text, size, 0);
        uint64_t news = 41;
        return write(atoi(args[3]), &news, 8) != 8;
    }
    if (!strcmp(what, "wait")) {
        if (count > 3) signal(SIGTERM, hear);
        write(1, "r", 1);
        while (!heard) pause();
        return 40 + heard;
    }
    if (!strcmp(what, "crash")) {
        if (args[2][0] == 'a') abort();
        if (args[2][0] == 's') *(volatile int *)16 = 1;
        raise(SIGUSR1);
        return 1;
    }
    if (!strcmp(what, "replace")) {
        char number[20];
        sprintf(number, "%d", getpid());
        char *more[] = {self, "same number", number, 0};
        execv(self, more);
        return 1;
    }
    if (!strcmp(what, "same number")) {
        printf("same number: %d, parent is there: %d\n", getpid() == atoi(args[2]), getppid() > 1);
        return 21;
    }
    if (!strcmp(what, "replace and wait")) {
        char *more[] = {self, "wait", "x", "term", 0};
        execv(self, more);
        return 1;
    }
    if (!strcmp(what, "signals")) {
        sigset_t blocked;
        sigprocmask(SIG_SETMASK, 0, &blocked);
        struct sigaction one, two;
        sigaction(SIGUSR1, 0, &one), sigaction(SIGUSR2, 0, &two);
        printf("blocked %d %d, ignored %d, handled %d\n", sigismember(&blocked, SIGUSR1), sigismember(&blocked, SIGHUP), two.sa_handler == SIG_IGN, one.sa_handler != SIG_DFL);
        return 0;
    }
    if (!strcmp(what, "group")) { printf("own group: %d, own session: %d\n", getpgrp() == getpid(), getsid(0) == getpid()); return 0; }
    if (!strcmp(what, "start")) {
        char *more[] = {self, "status", args[2], 0};
        return WEXITSTATUS(finish(start(0, 0, more))) + 1;
    }
    return 99;
}

static void *feed(void *to) {
    char block[7000];
    for (int i = 0; i < 300; i++) {
        memset(block, i, sizeof block);
        for (size_t at = 0; at < sizeof block;) at += write(*(int *)to, block + at, sizeof block - at);
    }
    close(*(int *)to);
    return 0;
}

int main(int count, char **args) {
    self = realpath(args[0], 0);
    if (count > 1) return other(count, args);
    signal(SIGPIPE, SIG_IGN);
    setenv("FRUIT", "Äpfel und Birnen", 1);

    say("wait without children", waitpid(-1, 0, 0) < 0 ? errno : 0);
    ended("status", finish(start(0, 0, (char *[]){self, "status", "7", 0})));
    ended("arguments", finish(start(0, 0, (char *[]){self, "args", "", "a b", "\"quoted\" \\", "日本", "%PATH%", "*", 0})));
    ended("grandchild", finish(start(0, 0, (char *[]){self, "start", "11", 0})));
    pid_t many[8];
    char numbers[8][4];
    for (int i = 0; i < 8; i++) { sprintf(numbers[i], "%d", i); many[i] = start(0, 0, (char *[]){self, "status", numbers[i], 0}); }
    int sum = 0;
    for (int i = 0; i < 8; i++) { int status; pid_t one = wait(&status); for (int j = 0; j < 8; j++) if (many[j] == one && WEXITSTATUS(status) == j) sum += 1 << j; }
    say("eight at once", sum);

    // Errors
    pid_t child;
    say("no such program", posix_spawn(&child, "./nothing", 0, 0, (char *[]){"x", 0}, environ));
    close(open("text", O_CREAT | O_WRONLY, 0755)), truncate("text", 100);
    say("no program", posix_spawn(&child, "./text", 0, 0, (char *[]){"x", 0}, environ));
    mkdir("folder", 0755);
    say("a folder", posix_spawn(&child, "./folder", 0, 0, (char *[]){"x", 0}, environ));
    say("no such program anywhere", posix_spawnp(&child, "no-such-program", 0, 0, (char *[]){"x", 0}, environ));
    say("still no children", waitpid(-1, 0, 0) < 0 ? errno : 0);

    // vfork
    volatile int shared = 1;
    child = vfork();
    if (!child) { shared = 2; _exit(5); }
    ended("vfork", finish(child)), say("shared memory", shared);
    child = vfork();
    if (!child) { close(0); execl(self, self, "is open", "0", (char *)0); _exit(1); }
    ended("closed in the child", finish(child)), say("open in the parent", fcntl(0, F_GETFD) >= 0);

    // Pipes
    int in[2], out[2];
    pipe2(in, O_CLOEXEC), pipe2(out, O_CLOEXEC);
    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions);
    posix_spawn_file_actions_adddup2(&actions, in[0], 0), posix_spawn_file_actions_adddup2(&actions, out[1], 1);
    child = start(&actions, 0, (char *[]){self, "copy", 0});
    close(in[0]), close(out[1]);
    pthread_t feeder;
    pthread_create(&feeder, 0, feed, &in[1]);
    unsigned long total = 0, mixed = 0;
    unsigned char buffer[9000];
    for (ssize_t size; (size = read(out[0], buffer, sizeof buffer)) > 0;) for (ssize_t i = 0; i < size; i++) total++, mixed = mixed * 31 + buffer[i];
    pthread_join(feeder, 0), close(out[0]);
    printf("through a pipe and back: %lu bytes, %lx\n", total, mixed);
    ended("copy", finish(child));
    child = start(0, 0, (char *[]){self, "is open", (sprintf(numbers[0], "%d", dup3(1, 50, O_CLOEXEC)), numbers[0]), 0});
    ended("closes on exec", finish(child)), close(50);

    FILE *file = popen("exit 4", "r");
    say("popen", WEXITSTATUS(pclose(file)));
    say("system", WEXITSTATUS(system("exit 3"))), say("there is a shell", system(0) != 0);

    // A pair of sockets, and a counter
    int pair[2], counter = eventfd(1, 0);
    socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
    char first[20], second[20], text[100] = {0};
    sprintf(first, "%d", pair[1]), sprintf(second, "%d", counter);
    child = start(0, 0, (char *[]){self, "talk", first, second, 0});
    close(pair[1]), send(pair[0], "question", 8, 0);
    size_t got = 0;
    for (ssize_t size; (size = recv(pair[0], text + got, sizeof text - got, 0)) > 0;) got += size;
    ended("talk", finish(child)), puts(text);
    uint64_t news = 0;
    read(counter, &news, 8), say("counter", news), close(pair[0]), close(counter);

    // A file with one position for both
    int log = open("log", O_CREAT | O_TRUNC | O_RDWR, 0644);
    write(log, "before ", 7);
    posix_spawn_file_actions_init(&actions), posix_spawn_file_actions_adddup2(&actions, log, 1);
    posix_spawn_file_actions_addchdir_np(&actions, "folder");
    ended("in another folder", finish(start(&actions, 0, (char *[]){self, "folder", 0})));
    write(log, "after", 5), memset(text, 0, sizeof text), pread(log, text, 99, 0), close(log), puts(text);
    getcwd((char *)buffer, sizeof buffer), say("still here", access("log", F_OK));

    // A script
    file = fopen("script", "w");
    fprintf(file, "#!%s args\nmore\n", self), fclose(file), chmod("script", 0755);
    posix_spawn(&child, "./script", 0, 0, (char *[]){"ignored", "one", "two", 0}, environ), ended("script", finish(child));

    // Signals
    struct sigaction on = {.sa_sigaction = on_child, .sa_flags = SA_SIGINFO | SA_RESTART};
    sigaction(SIGCHLD, &on, 0);
    sigset_t set, old;
    sigemptyset(&set), sigaddset(&set, SIGCHLD), sigprocmask(SIG_BLOCK, &set, &old);
    expected = child = start(0, 0, (char *[]){self, "status", "6", 0});
    while (!children) sigsuspend(&old);
    printf("SIGCHLD: %d, code %d, status %d, right one %d\n", children, last_code, last_status, last_was_right);
    siginfo_t info = {0};
    say("waitid", waitid(P_PID, child, &info, WEXITED | WNOWAIT)), say("status", info.si_status), say("right one", info.si_pid == child);
    struct rusage usage;
    memset(&usage, 1, sizeof usage);
    int status;
    say("wait4", wait4(child, &status, 0, &usage) == child), ended("then", status), say("short", usage.ru_utime.tv_sec < 5 && usage.ru_stime.tv_sec < 5);
    say("gone", waitpid(child, 0, 0) < 0 ? errno : 0);
    for (int asks = 0; asks < 2; asks++) {
        pipe2(out, O_CLOEXEC);
        posix_spawn_file_actions_init(&actions), posix_spawn_file_actions_adddup2(&actions, out[1], 1);
        expected = child = start(&actions, 0, (char *[]){self, "wait", "x", asks ? "term" : 0, 0});
        read(out[0], buffer, 1);
        say("still runs", waitpid(child, &status, WNOHANG)), say("is there", kill(child, 0));
        kill(child, SIGTERM), ended("TERM", finish(child));
        say("no longer there", kill(child, 0) < 0 ? errno : 0), close(out[0]), close(out[1]);
    }
    for (int i = 0; i < 2; i++) {
        pipe2(out, O_CLOEXEC);
        posix_spawn_file_actions_init(&actions), posix_spawn_file_actions_adddup2(&actions, out[1], 1);
        child = start(&actions, 0, (char *[]){self, "replace and wait", 0});
        read(out[0], buffer, 1), kill(child, i ? SIGKILL : SIGTERM), ended("in its place", finish(child)), close(out[0]), close(out[1]);
    }
    ended("replaces itself", finish(start(0, 0, (char *[]){self, "replace", 0})));
    close(2);
    ended("abort", finish(start(0, 0, (char *[]){self, "crash", "a", 0})));
    ended("bad address", finish(start(0, 0, (char *[]){self, "crash", "s", 0})));
    ended("USR1", finish(start(0, 0, (char *[]){self, "crash", "u", 0})));
    printf("last SIGCHLD: code %d, status %d\n", last_code, last_status);

    // What goes to the other program
    sigprocmask(SIG_SETMASK, &old, 0);
    signal(SIGUSR1, hear), signal(SIGUSR2, SIG_IGN);
    sigemptyset(&set), sigaddset(&set, SIGHUP), sigprocmask(SIG_BLOCK, &set, 0);
    finish(start(0, 0, (char *[]){self, "signals", 0}));
    posix_spawnattr_t how;
    posix_spawnattr_init(&how), posix_spawnattr_setflags(&how, POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETPGROUP);
    sigset_t mask, defaults;
    sigemptyset(&mask), sigaddset(&mask, SIGUSR1), posix_spawnattr_setsigmask(&how, &mask);
    sigemptyset(&defaults), sigaddset(&defaults, SIGUSR2), posix_spawnattr_setsigdefault(&how, &defaults);
    finish(start(0, &how, (char *[]){self, "signals", 0}));
    finish(start(0, &how, (char *[]){self, "group", 0})), finish(start(0, 0, (char *[]){self, "group", 0}));
    posix_spawnattr_setflags(&how, POSIX_SPAWN_SETSID), finish(start(0, &how, (char *[]){self, "group", 0}));
    signal(SIGCHLD, SIG_IGN);
    child = start(0, 0, (char *[]){self, "status", "0", 0});
    say("nobody waits", waitpid(child, 0, 0) < 0 ? errno : 0);

    fflush(stdout);
    execv(self, (char *[]){self, "status", "77", 0});
    return 1;
}
