// A lock of `flock` belongs to an opened file, which several processes can have. It stays until the last one closes it.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>

static void say(const char *what, int result) { printf("%s: %d %s\n", what, result, result < 0 ? strerror(errno) : ""); fflush(stdout); }
// Somebody else's try, who has opened the file separately.
static void other(const char *when, int how) {
  int f = open("lock", O_RDWR);
  printf("%s, ", when); say("another one", flock(f, how | LOCK_NB));
  close(f);
}
static void of_file(int f, const char *what, int command, short type) {
  struct flock lock = {.l_type = type, .l_whence = SEEK_SET, .l_start = 10, .l_len = 5};
  say(what, fcntl(f, command, &lock));
}
static void wait_for(pid_t child) { int status; waitpid(child, &status, 0); if (status) printf("the child ends with %x\n", status); }

int main(int count, char **args) {
  char c, program[4096] = {0};
  setbuf(stdout, 0);
  if (count == 3) { write(atoi(args[2]), "r", 1); read(atoi(args[1]), &c, 1); return 0; }
  if (readlink("/proc/self/exe", program, sizeof program - 1) < 0) return 1;
  int mine = open("lock", O_RDWR | O_CREAT, 0644);
  // As in a shell script: `exec 9>lock; flock 9`.
  pid_t child = fork();
  if (!child) { say("the child locks", flock(mine, LOCK_EX)); _exit(0); }
  wait_for(child);
  // Long enough for the last traces of it to be gone.
  usleep(300000);
  other("after it ended", LOCK_EX);
  other("to share", LOCK_SH);
  say("the parent has it already", flock(mine, LOCK_EX | LOCK_NB));
  say("and shares it", flock(mine, LOCK_SH | LOCK_NB));
  other("to share", LOCK_SH);
  other("alone", LOCK_EX);
  say("unlocks", flock(mine, LOCK_UN));
  other("then", LOCK_EX);

  // The child's copy keeps the lock, after the parent has closed its own.
  int go[2], ready[2];
  say("pipes", pipe(go) + pipe(ready));
  say("locks again", flock(mine, LOCK_EX));
  child = fork();
  if (!child) { close(go[1]); write(ready[1], "r", 1); read(go[0], &c, 1); _exit(0); }
  read(ready[0], &c, 1);
  close(mine);
  other("closed here", LOCK_EX);
  close(go[1]);
  wait_for(child);
  other("closed everywhere", LOCK_EX);

  // A program that the child starts has it too.
  if (pipe(go) + pipe(ready)) return 1;
  mine = open("lock", O_RDWR);
  say("locks", flock(mine, LOCK_EX));
  child = fork();
  if (!child) {
    char a[12], b[12];
    close(go[1]); sprintf(a, "%d", go[0]); sprintf(b, "%d", ready[1]);
    execl(program, program, a, b, (char *)0);
    _exit(1);
  }
  close(mine);
  read(ready[0], &c, 1);
  other("in a program", LOCK_EX);
  close(go[1]);
  wait_for(child);
  other("after that", LOCK_EX);

  // The same when a signal ends the only one that has it.
  if (pipe(ready)) return 1;
  child = fork();
  if (!child) {
    mine = open("lock", O_RDWR);
    say("the child locks", flock(mine, LOCK_EX));
    of_file(mine, "and a part", F_SETLK, F_WRLCK);
    write(ready[1], "r", 1);
    for (;;) pause();
  }
  read(ready[0], &c, 1);
  other("held", LOCK_EX);
  mine = open("lock", O_RDWR);
  of_file(mine, "held as well", F_SETLK, F_WRLCK);
  kill(child, SIGKILL);
  waitpid(child, 0, 0);
  other("killed", LOCK_EX);
  of_file(mine, "killed as well", F_SETLK, F_WRLCK);
  close(mine);

  // Unlocked by a child, it's unlocked for all.
  mine = open("lock", O_RDWR);
  say("locks", flock(mine, LOCK_EX));
  child = fork();
  if (!child) { say("the child unlocks", flock(mine, LOCK_UN)); _exit(0); }
  wait_for(child);
  other("unlocked", LOCK_EX);

  // Parts of a file: those of an opened file are shared as well, and those of a process aren't.
  int second = open("lock", O_RDWR);
  child = fork();
  if (!child) { of_file(mine, "the child locks a part", F_OFD_SETLK, F_WRLCK); _exit(0); }
  wait_for(child);
  of_file(second, "another one", F_OFD_SETLK, F_WRLCK);
  of_file(mine, "the same", F_OFD_SETLK, F_RDLCK);
  of_file(second, "another one reads", F_OFD_SETLK, F_RDLCK);
  close(mine);
  of_file(second, "closed", F_OFD_SETLK, F_WRLCK);
  close(second);
  mine = open("lock", O_RDWR);
  of_file(mine, "a process locks a part", F_SETLK, F_WRLCK);
  child = fork();
  if (!child) { of_file(mine, "its child", F_SETLK, F_WRLCK); _exit(0); }
  wait_for(child);
  close(mine);
  mine = open("lock", O_RDWR);
  child = fork();
  if (!child) { of_file(mine, "a child locks a part", F_SETLK, F_WRLCK); _exit(0); }
  wait_for(child);
  of_file(mine, "its parent", F_SETLK, F_WRLCK);
  close(mine);
  return 0;
}
