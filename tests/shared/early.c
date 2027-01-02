// Signals that come while a program has only just begun: after `fork`, and while another program takes its place.
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { TIMES = 60 };
static volatile sig_atomic_t came;
static void note(int signal) { came = signal; }
static void rest(long microseconds) { struct timespec t = {microseconds / 1000000, microseconds % 1000000 * 1000}; nanosleep(&t, 0); }
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }

// Whether the child ends in time, and how. One that heard nothing is ended for sure.
static int end_of(pid_t child) {
  int status;
  for (double limit = now() + 5; now() < limit; rest(200)) if (waitpid(child, &status, WNOHANG) == child) return status;
  kill(child, SIGKILL);
  waitpid(child, &status, 0);
  return -1;
}

static void waits(void) { for (;;) pause(); }
static void works(void) { for (volatile unsigned long n = 0;; n++); }
static void hears(void) { while (!came) { struct timespec t = {0, 1000000}; nanosleep(&t, 0); } _exit(3); }
static const char *own;
static void becomes(void) { execl(own, own, "waits", (char *)0); _exit(1); }

static void try(const char *what, void (*child_does)(void), int signal, int should, long longest) {
  int right = 0, lost = 0;
  // After three that heard nothing it's clear enough.
  for (int i = 0; i < TIMES && lost < 3; i++) {
    pid_t child = fork();
    if (!child) child_does();
    if (longest) rest(longest * i / TIMES);
    kill(child, signal);
    int status = end_of(child);
    right += status == should;
    lost += status == -1;
  }
  printf("%s: %d of %d right, %d lost\n", what, right, TIMES, lost);
}

int main(int count, char **args) {
  setvbuf(stdout, 0, _IONBF, 0);
  own = args[0];
  if (count > 1) waits();
  // All that begin from here on have this open, so that it ends once none of them is left.
  int all[2];
  pipe(all);
  try("one that waits", waits, SIGTERM, SIGTERM, 0);
  try("one that works", works, SIGTERM, SIGTERM, 0);
  try("another program", becomes, SIGTERM, SIGTERM, 20000);
  signal(SIGUSR1, note);
  try("one with a handler", hears, SIGUSR1, 3 << 8, 0);
  // It's let wait until the child asks for it.
  sigset_t set, before;
  sigemptyset(&set);
  sigaddset(&set, SIGUSR1);
  sigprocmask(SIG_BLOCK, &set, &before);
  int right = 0;
  for (int i = 0, lost = 0; i < TIMES && lost < 3; i++) {
    pid_t child = fork();
    if (!child) { while (!came) sigsuspend(&before); _exit(4); }
    kill(child, SIGUSR1);
    int status = end_of(child);
    right += status == 4 << 8;
    lost += status == -1;
  }
  printf("one that lets it wait: %d of %d right\n", right, TIMES);
  close(all[1]);
  struct pollfd one = {all[0], POLLIN, 0};
  printf("nobody is left: %s\n", poll(&one, 1, 5000) == 1 && one.revents & POLLHUP ? "yes" : "no");
  return 0;
}
