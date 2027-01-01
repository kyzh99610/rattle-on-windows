// Terminals without a window: how lines are edited and shown, signals, sessions, and who may read.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

#define SAY(what, call) do { errno = 0; long done = call; printf("%s: %ld %s\n", what, done, done < 0 ? strerror(errno) : ""); } while (0)

static int shows, runs;

static void print(const char *what, const char *text, long size) {
  printf("%s: %ld \"", what, size);
  for (long i = 0; i < size; i++) {
    unsigned char c = text[i];
    if (c == '\n') printf("\\n"); else if (c == '\r') printf("\\r"); else if (c == '\b') printf("\\b"); else if (c < 32 || c > 126) printf("\\x%02x", c); else putchar(c);
  }
  printf("\" %s\n", size < 0 ? strerror(errno) : "");
}

// Reads what is there, if anything.
static void see(const char *what, int from) {
  char text[4096];
  long all = 0;
  struct pollfd p = { from, POLLIN, 0 };
  while (poll(&p, 1, 60) > 0) {
    long size = read(from, text + all, sizeof text - all);
    if (size <= 0) { if (!all) { print(what, text, size); return; } break; }
    all += size;
  }
  print(what, text, all);
}

static void type(const char *text) { if (write(shows, text, strlen(text)) < 0) perror("type"); }

static void change(int which, int bits, int on) {
  struct termios t;
  tcgetattr(runs, &t);
  tcflag_t *flags[] = { &t.c_iflag, &t.c_oflag, &t.c_cflag, &t.c_lflag };
  if (on) *flags[which] |= bits; else *flags[which] &= ~bits;
  tcsetattr(runs, TCSANOW, &t);
}

static void raw(int least, int time) {
  struct termios t;
  tcgetattr(runs, &t);
  cfmakeraw(&t);
  t.c_cc[VMIN] = least;
  t.c_cc[VTIME] = time;
  tcsetattr(runs, TCSANOW, &t);
}

static void lines(void) {
  struct termios t;
  tcgetattr(runs, &t);
  printf("new: %o %o %o %o, %d %d %d %d\n", t.c_iflag, t.c_oflag, t.c_cflag & ~CBAUD, t.c_lflag, t.c_cc[VINTR], t.c_cc[VERASE], t.c_cc[VEOF], t.c_cc[VMIN]);
  type("hello");
  see("not yet", runs);
  see("echo", shows);
  type(" you\r");
  see("line", runs);
  see("rest of the echo", shows);
  type("ab\x7f" "c\n");
  see("erased", runs);
  see("its echo", shows);
  type("one two  three\x17\x17" "x\n");
  see("erased words", runs);
  see("their echo", shows);
  type("gone\x15" "left\n");
  see("erased line", runs);
  see("its echo", shows);
  type("a\tbc\t\x7f\x7f\x7f\x7fz\n");
  see("erased tabs", runs);
  see("their echo", shows);
  type("\x16\x03\x01q\x12\n");
  see("quoted", runs);
  see("its echo", shows);
  type("end\x04" "more\n\x04");
  char text[64];
  for (int i = 0; i < 3; i++) { long size = read(runs, text, sizeof text); print("with an end", text, size); }
  see("echo", shows);
  type("first\nsecond\n");
  long size = read(runs, text, 3);
  print("part", text, size);
  see("rest", runs);
  see("echo", shows);
  change(3, ECHO, 0);
  type("secret\n");
  see("without echo", runs);
  see("nothing", shows);
  change(3, ECHONL, 1);
  type("secret\n");
  see("without echo", runs);
  see("new line", shows);
  change(3, ECHO, 1);
  change(0, IUTF8, 1);
  type("\xc3\xa4\xe2\x82\xac\x7f!\n");
  see("letters", runs);
  see("their echo", shows);
}

static void output(void) {
  if (write(runs, "a\nb\tc\n", 6) != 6) perror("write");
  see("output", shows);
  change(1, OPOST, 0);
  if (write(runs, "a\nb\n", 4) != 4) perror("write");
  see("as it is", shows);
  change(1, OPOST, 1);
  change(1, TABDLY, 1);
  if (write(runs, "ab\tc\n", 5) != 5) perror("write");
  see("tabs", shows);
  type("\x13");
  usleep(20000);
  fcntl(runs, F_SETFL, O_RDWR | O_NONBLOCK);
  SAY("stopped", write(runs, "later\n", 6));
  type("\x11");
  usleep(20000);
  SAY("goes on", write(runs, "later\n", 6));
  see("later", shows);
  fcntl(runs, F_SETFL, O_RDWR);
}

static void letters(void) {
  raw(1, 0);
  type("a\r\n\x03\x04\x7f");
  see("raw", runs);
  see("no echo", shows);
  raw(0, 0);
  char text[16];
  long size = read(runs, text, 16);
  print("never waits", text, size);
  raw(0, 2);
  size = read(runs, text, 16);
  print("waits a little", text, size);
  type("x");
  size = read(runs, text, 16);
  print("no more", text, size);
  raw(3, 0);
  type("12");
  struct pollfd p = { runs, POLLIN, 0 };
  printf("too few: %d\n", poll(&p, 1, 50));
  type("34");
  printf("enough: %d\n", poll(&p, 1, 1000));
  size = read(runs, text, 16);
  print("all", text, size);
}

static void about(void) {
  struct stat a, b;
  char name[64], link[64], path[64];
  int number;
  SAY("number", ioctl(shows, TIOCGPTN, &number) * 0);
  snprintf(name, sizeof name, "/dev/pts/%d", number);
  printf("same name %d, %d %d\n", !strcmp(name, ttyname(runs)), isatty(shows), isatty(runs));
  fstat(runs, &a);
  SAY("stat", stat(name, &b));
  // Whether others may write to a terminal is up to how the system set up /dev/pts.
  printf("same %d, %o, %d %d\n", a.st_ino == b.st_ino && a.st_rdev == b.st_rdev, b.st_mode & ~020, major(b.st_rdev), (int)minor(b.st_rdev) == number);
  snprintf(path, sizeof path, "/proc/self/fd/%d", runs);
  long size = readlink(path, link, sizeof link - 1);
  link[size] = 0;
  printf("link %d\n", !strcmp(link, name));
  fstat(shows, &a);
  printf("other side %o, %d %d\n", a.st_mode, major(a.st_rdev), minor(a.st_rdev));
  struct winsize w = { 30, 90, 1, 2 };
  SAY("size", ioctl(shows, TIOCSWINSZ, &w));
  memset(&w, 0, sizeof w);
  ioctl(runs, TIOCGWINSZ, &w);
  printf("%d %d %d %d\n", w.ws_row, w.ws_col, w.ws_xpixel, w.ws_ypixel);
  SAY("not its own", tcgetpgrp(runs));
  printf("session %d\n", (int)tcgetsid(runs));
}

static volatile int seen[65];
static void on_signal(int signal) { seen[signal]++; }

static void wait_for(int signal) { for (int i = 0; i < 400 && !seen[signal]; i++) usleep(5000); printf("signal %d: %d\n", signal, seen[signal]); seen[signal] = 0; }

// A session of its own on that terminal.
static void session(void) {
  struct winsize w = { 24, 80, 0, 0 };
  int pid = forkpty(&shows, 0, 0, &w);
  if (!pid) {
    setvbuf(stdout, 0, _IONBF, 0);
    for (int s = 1; s < 32; s++) if (s != SIGKILL && s != SIGSTOP && s != SIGCHLD && s != SIGTSTP && s != SIGTTIN) signal(s, on_signal);
    signal(SIGTTOU, SIG_IGN);
    printf("leads %d, in front %d, session %d\n", getsid(0) == getpid(), tcgetpgrp(0) == getpid(), (int)tcgetsid(0) == getpid());
    int own = open("/dev/tty", O_RDWR);
    printf("/dev/tty %d, %s\n", own >= 0, ttyname(own) ? "has a name" : strerror(errno));
    printf("ready\n");
    wait_for(SIGINT);
    wait_for(SIGWINCH);
    ioctl(0, TIOCGWINSZ, &w);
    printf("now %d %d\n", w.ws_row, w.ws_col);
    // Another group in front gets the signals.
    int child = fork();
    if (!child) { for (int s = 1; s < 32; s++) signal(s, SIG_DFL); for (;;) pause(); }
    setpgid(child, child);
    SAY("in front", tcsetpgrp(0, child));
    printf("ready\n");
    int status;
    waitpid(child, &status, WUNTRACED);
    printf("halted %d by %d, own %d\n", WIFSTOPPED(status), WSTOPSIG(status), seen[SIGTSTP]);
    kill(child, SIGCONT);
    waitpid(child, &status, WCONTINUED);
    printf("goes on %d\n", WIFCONTINUED(status));
    printf("ready\n");
    waitpid(child, &status, 0);
    printf("ended %d by %d, own %d\n", WIFSIGNALED(status), WTERMSIG(status), seen[SIGQUIT]);
    // One that isn't in front can't read.
    tcsetpgrp(0, getpid());
    child = fork();
    if (!child) {
      setpgid(0, 0);
      char text[16];
      long size = read(0, text, sizeof text);
      print("now in front", text, size);
      _exit(5);
    }
    setpgid(child, child);
    waitpid(child, &status, WUNTRACED);
    printf("halted %d by %d\n", WIFSTOPPED(status), WSTOPSIG(status));
    tcsetpgrp(0, child);
    kill(child, SIGCONT);
    printf("ready\n");
    waitpid(child, &status, 0);
    printf("ended with %d\n", WEXITSTATUS(status));
    tcsetpgrp(0, getpid());
    printf("ready\n");
    char text[16];
    long size = read(0, text, sizeof text);
    int error = errno;
    FILE *to = fopen("terminals.txt", "w");
    setvbuf(to, 0, _IONBF, 0);
    for (int i = 0; i < 400 && !seen[SIGHUP]; i++) usleep(5000);
    fprintf(to, "after the end: %ld %s, hang up %d\n", size, size < 0 ? strerror(error) : "", seen[SIGHUP]);
    size = write(1, "x", 1);
    fprintf(to, "write: %ld %s\n", size, strerror(errno));
    fclose(to);
    _exit(7);
  }
  char text[8192];
  long all = 0;
  for (int step = 0; step < 6; step++) {
    // Up to where it waits for something.
    char *ready;
    while (text[all] = 0, !(ready = strstr(text, "ready\r\n"))) { long size = read(shows, text + all, sizeof text - 1 - all); if (size <= 0) break; all += size; }
    print("says", text, ready ? ready - text : all);
    if (!ready) break;
    all -= ready + 7 - text;
    memmove(text, ready + 7, all);
    if (step == 0) { usleep(20000); type("\x03"); struct winsize w = { 40, 100, 0, 0 }; usleep(50000); ioctl(shows, TIOCSWINSZ, &w); }
    else if (step == 1) { usleep(50000); type("\x1a"); }
    else if (step == 2) { usleep(50000); type("\x1c"); }
    else if (step == 3) type("line\n");
    else break;
  }
  usleep(50000);
  close(shows);
  int status;
  waitpid(pid, &status, 0);
  printf("ended with %d\n", WEXITSTATUS(status));
  FILE *from = fopen("terminals.txt", "r");
  while (fgets(text, sizeof text, from)) fputs(text, stdout);
  fclose(from);
  unlink("terminals.txt");
}

int main(void) {
  setvbuf(stdout, 0, _IONBF, 0);
  SAY("open", openpty(&shows, &runs, 0, 0, 0) * 0);
  about();
  lines();
  output();
  letters();
  close(runs);
  struct pollfd p = { shows, POLLIN, 0 };
  SAY("closed", poll(&p, 1, 1000));
  printf("%d\n", p.revents);
  char text[8];
  SAY("read", read(shows, text, 8));
  runs = open(ptsname(shows), O_RDWR | O_NOCTTY);
  type("again");
  see("opened again", runs);
  int other = runs;
  close(shows);
  SAY("read", read(other, text, 8));
  SAY("write", write(other, "x", 1));
  p.fd = other;
  poll(&p, 1, 0);
  printf("%d\n", p.revents);
  close(other);
  session();
}
