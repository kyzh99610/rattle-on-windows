// Runs programs that Linux and Windows both have, though their own differ.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

// Windows ends its lines with two characters.
static void show(const char *what, FILE *from) {
    printf("%s:", what);
    for (int c; (c = getc(from)) != EOF;) if (c != '\r') putchar(c == '\n' ? '/' : c);
    putchar('\n'), fflush(stdout);
}

static int finish(pid_t child) { int status = 0; waitpid(child, &status, 0); return WIFEXITED(status) ? WEXITSTATUS(status) : 1000 + WTERMSIG(status); }

static void sort(const char *what, int in[2], int out[2]) {
    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions);
    posix_spawn_file_actions_adddup2(&actions, in[0], 0), posix_spawn_file_actions_adddup2(&actions, out[1], 1);
    for (int i = 0; i < 2; i++) posix_spawn_file_actions_addclose(&actions, in[i]), posix_spawn_file_actions_addclose(&actions, out[i]);
    pid_t child;
    int error = posix_spawnp(&child, "sort", &actions, 0, (char *[]){"sort", 0}, environ);
    if (error) printf("sort: %s\n", strerror(error));
    close(in[0]), close(out[1]);
    write(in[1], "pear\nap", 7), usleep(20000), write(in[1], "ple\nfig\n", 8), close(in[1]);
    FILE *from = fdopen(out[0], "r");
    show(what, from), fclose(from);
    printf("sort ends with %d\n", finish(child));
}

int main(void) {
    char text[200];
    FILE *from = popen("echo hello", "r");
    show("echo", from), printf("%d\n", WEXITSTATUS(pclose(from)));
    from = popen("mkdir inside && cd inside && echo done", "r");
    show("a longer line", from), pclose(from), printf("made %d\n", access("inside", F_OK));
    printf("exit %d\n", WEXITSTATUS(system("cd inside && exit 4")));
    printf("no such command %d\n", WEXITSTATUS(system("no-such-command 2>error.txt")) != 0);

    int in[2], out[2];
    pipe(in), pipe(out), sort("through pipes", in, out);
    socketpair(AF_UNIX, SOCK_STREAM, 0, in), socketpair(AF_UNIX, SOCK_STREAM, 0, out), sort("through pairs", in, out);

    FILE *to = popen("sort", "w");
    fprintf(to, "1\n"), printf("pclose %d\n", WEXITSTATUS(pclose(to)) * 0);

    // The variables go to the other program, and only the new ones of this one
    setenv("COLOUR", "blue and green", 1);
    from = popen("echo $COLOUR%COLOUR%", "r");
    fgets(text, sizeof text, from), pclose(from), printf("variables %d\n", strstr(text, "blue and green") != 0);

    // It runs in a child, in the place of this program, and ends when a signal comes
    pipe(out), fflush(stdout);
    pid_t child = fork();
    if (!child) { dup2(out[1], 1), close(out[0]), close(out[1]); execlp("sh", "sh", "-c", "echo in its place", (char *)0); execl("/bin/sh", "sh", "-c", "echo in its place", (char *)0); _exit(1); }
    close(out[1]), from = fdopen(out[0], "r"), show("after fork", from), fclose(from), printf("%d\n", finish(child));
    pipe(in);
    char *waits[] = {"sort", 0};
    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions), posix_spawn_file_actions_adddup2(&actions, in[0], 0), posix_spawn_file_actions_addclose(&actions, in[1]);
    posix_spawnp(&child, "sort", &actions, 0, waits, environ);
    int status;
    usleep(50000), printf("still runs %d\n", waitpid(child, &status, WNOHANG));
    kill(child, SIGTERM), printf("ends with %d\n", finish(child));
    printf("nobody %d\n", wait(0) < 0 && errno == ECHILD);
    return 0;
}
