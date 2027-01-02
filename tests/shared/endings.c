// Sockets of one computer that wait only for a while, and numbers that stand for programs (pidfd).
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static const char *how(long result) { return result < 0 ? strerror(errno) : "fine"; }
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static int ending(pid_t which, int flags) { return syscall(SYS_pidfd_open, which, flags); }
static void nothing(int signal) { (void)signal; }

// Whether it took about that long, where a busy computer may take longer.
static const char *took(double start, double least) { double time = now() - start; return time < least - 0.01 ? "too early" : time > least + 2 ? "too late" : "in time"; }

static void limits(void) {
  int pair[2], lists[2], name;
  char text[1 << 16];
  socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
  struct timeval limit = {0, 200000}, found = {9, 9}, wrong = {0, 1000000};
  socklen_t size = sizeof found;
  getsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &found, &size);
  printf("at first: %ld.%06ld, %d\n", (long)found.tv_sec, (long)found.tv_usec, (int)size);
  printf("wrong: %s\n", how(setsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &wrong, sizeof wrong)));
  printf("set: %s\n", how(setsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit)));
  printf("set: %s\n", how(setsockopt(pair[0], SOL_SOCKET, SO_SNDTIMEO, &limit, sizeof limit)));
  getsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &found, &size);
  printf("then: %d\n", (int)found.tv_sec);
  double start = now();
  long got = recv(pair[0], text, 10, 0);
  printf("recv: %s", how(got));
  printf(", %s\n", took(start, 0.2));
  start = now();
  got = read(pair[0], text, 10);
  printf("read: %s", how(got));
  printf(", %s\n", took(start, 0.2));
  write(pair[1], "abc", 3);
  start = now();
  got = recv(pair[0], text, 10, MSG_WAITALL);
  printf("all of it: %ld, %s\n", got, took(start, 0.2));
  // Until nothing goes in any more.
  start = now();
  while ((got = write(pair[0], text, sizeof text)) > 0);
  printf("write: %s", how(got));
  printf(", %s\n", took(start, 0.2));

  // A child has the same limits.
  if (!fork()) {
    start = now();
    got = recv(pair[0], text, 10, 0);
    printf("in the child: %s", how(got));
    printf(", %s\n", took(start, 0.2));
    fflush(stdout);
    _exit(0);
  }
  wait(0);

  // A signal ends a call with a limit, even if calls should start again.
  struct sigaction action = {.sa_handler = nothing, .sa_flags = SA_RESTART};
  sigaction(SIGALRM, &action, 0);
  struct itimerval soon = {{0, 0}, {0, 50000}};
  setitimer(ITIMER_REAL, &soon, 0);
  printf("with a signal: %s\n", how(recv(pair[0], text, 10, 0)));

  name = socket(AF_UNIX, SOCK_STREAM, 0);
  struct sockaddr_un at = {AF_UNIX, "waits"};
  bind(name, (void *)&at, sizeof at);
  listen(name, 1);
  setsockopt(name, SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit);
  start = now();
  got = accept(name, 0, 0);
  printf("accept: %s", how(got));
  printf(", %s\n", took(start, 0.2));
  socketpair(AF_UNIX, SOCK_DGRAM, 0, lists);
  setsockopt(lists[0], SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit);
  start = now();
  got = recv(lists[0], text, 10, 0);
  printf("a datagram: %s", how(got));
  printf(", %s\n", took(start, 0.2));
}

static void programs(void) {
  printf("nobody: %s", how(ending(0, 0)));
  printf(", %s", how(ending(-5, 0)));
  printf(", %s\n", how(ending(getpid(), 1)));
  int own = ending(getpid(), 0);
  struct pollfd one = {own, POLLIN, 0};
  printf("itself: %s, ready: %d, closes: %d\n", how(own), poll(&one, 1, 0), fcntl(own, F_GETFD));
  printf("read: %s\n", how(read(own, &one, 4)));
  char link[64] = {0}, name[32];
  sprintf(name, "/proc/self/fd/%d", own);
  readlink(name, link, sizeof link - 1);
  printf("its name: %s\n", strncmp(link, "anon_inode:[pidfd]", 18) && strncmp(link, "pidfd:", 6) ? link : "pidfd");

  int hold[2];
  pipe(hold);
  pid_t child = fork();
  if (!child) { char c; close(hold[1]); read(hold[0], &c, 1); _exit(7); }
  close(hold[0]);
  int its = ending(child, 0), waits = epoll_create1(0);
  struct epoll_event event = {EPOLLIN, {.u32 = 5}}, came = {0};
  epoll_ctl(waits, EPOLL_CTL_ADD, its, &event);
  printf("it runs: %d", epoll_wait(waits, &came, 1, 100));
  siginfo_t info = {0};
  printf(", %s", how(waitid(3, its, &info, WEXITED | WNOHANG)));
  printf(" %d", info.si_pid);
  printf(", a signal: %s\n", how(syscall(SYS_pidfd_send_signal, its, 0, 0, 0)));
  close(hold[1]);
  printf("it ends: %d", epoll_wait(waits, &came, 1, 10000));
  printf(", %u", came.data.u32);
  printf(", %s", how(waitid(3, its, &info, WEXITED | WNOHANG)));
  printf(" %d %d %d\n", info.si_pid == child, info.si_code == CLD_EXITED, info.si_status);
  printf("once more: %s\n", how(waitid(3, its, &info, WEXITED | WNOHANG)));

  child = fork();
  if (!child) for (;;) pause();
  its = ending(child, O_NONBLOCK);
  printf("without waiting: %s", how(waitid(3, its, &info, WEXITED)));
  printf(", %s", how(syscall(SYS_pidfd_send_signal, its, SIGTERM, 0, 0)));
  one.fd = its;
  printf(", ready: %d", poll(&one, 1, 10000));
  printf(", %s", how(waitid(3, its, &info, WEXITED)));
  printf(" %d %d\n", info.si_code == CLD_KILLED, info.si_status);

  // The child of a child, which this program can't wait for.
  int tell[2];
  pipe(tell);
  pipe(hold);
  child = fork();
  if (!child) {
    pid_t next = fork();
    if (!next) { char c; close(hold[1]); close(tell[0]); close(tell[1]); read(hold[0], &c, 1); _exit(0); }
    write(tell[1], &next, sizeof next);
    close(hold[1]);
    waitpid(next, 0, 0);
    _exit(0);
  }
  close(hold[0]);
  pid_t next;
  read(tell[0], &next, sizeof next);
  one.fd = ending(next, 0);
  printf("another's child: %s", how(one.fd));
  printf(", %d", poll(&one, 1, 50));
  printf(", %s", how(waitid(3, one.fd, &info, WEXITED | WNOHANG)));
  close(hold[1]);
  printf(", ready: %d\n", poll(&one, 1, 10000));
  waitpid(child, 0, 0);
  printf("no such number: %s\n", how(waitid(3, 99, &info, WEXITED)));
}

int main(void) {
  setvbuf(stdout, 0, _IONBF, 0);
  limits();
  programs();
  return 0;
}
