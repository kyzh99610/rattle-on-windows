// What `inotify` tells of changes. Each step is followed by its events.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/inotify.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

// Windows doesn't tell who opens and reads files.
#define ALL (IN_MODIFY | IN_ATTRIB | IN_CLOSE_WRITE | IN_MOVE | IN_CREATE | IN_DELETE | IN_DELETE_SELF | IN_MOVE_SELF)

static int all;
static const struct { uint32_t bit; const char *name; } bits[] = {
  {IN_MODIFY, "MODIFY"}, {IN_ATTRIB, "ATTRIB"}, {IN_CLOSE_WRITE, "CLOSE_WRITE"}, {IN_MOVED_FROM, "MOVED_FROM"}, {IN_MOVED_TO, "MOVED_TO"}, {IN_CREATE, "CREATE"},
  {IN_DELETE, "DELETE"}, {IN_DELETE_SELF, "DELETE_SELF"}, {IN_MOVE_SELF, "MOVE_SELF"}, {IN_IGNORED, "IGNORED"}, {IN_Q_OVERFLOW, "OVERFLOW"}, {IN_ISDIR, "ISDIR"},
};

static void events(const char *step) {
  _Alignas(8) char text[4096];
  static uint32_t last_cookie;
  // The system merges the same twice only until somebody reads the first.
  _Alignas(8) char last[300] = {0};
  printf("%s:\n", step);
  struct pollfd wait = {.fd = all, .events = POLLIN};
  while (poll(&wait, 1, 400) == 1) {
    ssize_t size = read(all, text, sizeof text);
    if (size < 0) { printf("  %s\n", strerror(errno)); return; }
    for (char *at = text; at < text + size;) {
      struct inotify_event *e = (void *)at;
      size_t whole = sizeof *e + e->len;
      if (whole <= sizeof last) { if (!memcmp(last, at, whole)) { at += whole; continue; } memset(last, 0, sizeof last); memcpy(last, at, whole); }
      printf("  %d", e->wd);
      uint32_t left = e->mask;
      for (size_t i = 0; i < sizeof bits / sizeof *bits; i++) if (left & bits[i].bit) { printf(" %s", bits[i].name); left &= ~bits[i].bit; }
      if (left) printf(" %x", left);
      if (e->len) printf(" %s", e->name);
      if (e->len % 16) printf(" length %u", e->len);
      if (e->mask & IN_MOVED_FROM) { last_cookie = e->cookie; printf(e->cookie ? " with a cookie" : " without one"); }
      else if (e->mask & IN_MOVED_TO) printf(e->cookie && e->cookie == last_cookie ? " the same" : " another");
      else if (e->cookie) printf(" cookie");
      printf("\n");
      at += whole;
    }
  }
}
// Of how many files named q00 to q99 it tells each kind of event.
static void counts(const char *step) {
  _Alignas(8) char text[4096];
  uint32_t seen[100] = {0};
  struct pollfd wait = {.fd = all, .events = POLLIN};
  while (poll(&wait, 1, 400) == 1) {
    ssize_t size = read(all, text, sizeof text);
    for (char *at = text; at < text + size;) {
      struct inotify_event *e = (void *)at;
      if (e->len && e->name[0] == 'q') seen[atoi(e->name + 1)] |= e->mask;
      at += sizeof *e + e->len;
    }
  }
  printf("%s:", step);
  for (size_t i = 0; i < sizeof bits / sizeof *bits; i++) {
    int files = 0;
    for (int f = 0; f < 100; f++) files += (seen[f] & bits[i].bit) != 0;
    if (files) printf(" %d %s", files, bits[i].name);
  }
  printf("\n");
}
static void say(const char *what, int result) { if (result < 0) printf("%s: %s\n", what, strerror(errno)); else printf("%s: %d\n", what, result); }
static void put(const char *name, const char *text, int flags) { int f = open(name, O_WRONLY | flags, 0644); if (write(f, text, strlen(text)) < 0) perror(name); close(f); }

int main(void) {
  setbuf(stdout, 0);
  all = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
  char small[20];
  say("nothing to read", read(all, small, sizeof small));
  mkdir("w", 0755); mkdir("w/sub", 0755); mkdir("outside", 0755); put("outside/old", "old", O_CREAT);
  say("watch", inotify_add_watch(all, "w", ALL));
  say("again", inotify_add_watch(all, "./w/../w", ALL));
  say("below", inotify_add_watch(all, "w/sub", ALL));
  say("missing", inotify_add_watch(all, "nothing", ALL));
  say("no events", inotify_add_watch(all, "w", 0));
  say("only folders", inotify_add_watch(all, "outside/old", ALL | IN_ONLYDIR));
  say("not again", inotify_add_watch(all, "w", ALL | IN_MASK_CREATE));
  say("no such watch", inotify_rm_watch(all, 77));
  say("another kind", inotify_add_watch(0, "w", ALL));

  put("w/a", "text", O_CREAT); events("new file");
  put("w/a", "more", O_APPEND); events("appended");
  put("w/a", "new", O_TRUNC); events("written again");
  chmod("w/a", 0755); events("chmod");
  rename("w/a", "w/b"); events("renamed");
  rename("w/b", "w/sub/b"); events("moved below");
  rename("w/sub/b", "outside/b"); events("moved out");
  rename("outside/old", "w/old"); events("moved in");
  put("w/.tmp", "saved", O_CREAT); rename("w/.tmp", "w/old"); events("saved as editors do");
  link("w/old", "w/linked"); events("linked");
  symlink("old", "w/symbolic"); events("symbolic link");
  mkdir("w/new", 0755); events("new folder");
  rename("w/new", "w/newer"); events("folder renamed");
  unlink("w/old"); unlink("w/linked"); unlink("w/symbolic"); rmdir("w/newer"); events("deleted");

  rename("w/sub", "w/moved"); events("watched folder renamed");
  put("w/moved/inside", "text", O_CREAT); events("file in there");
  unlink("w/moved/inside"); rmdir("w/moved"); events("watched folder deleted");

  // A file by itself
  put("file", "one", O_CREAT);
  say("file", inotify_add_watch(all, "file", ALL));
  put("file", "two two", 0); events("written");
  chmod("file", 0600); events("chmod");
  rename("file", "file2"); events("renamed");
  put("file2", "three", O_APPEND); events("written there");
  unlink("file2"); events("deleted");

  // A file that is written without being closed
  int held = open("w/log", O_WRONLY | O_CREAT, 0644);
  if (write(held, "a", 1) < 0) return 1;
  events("first line");
  if (write(held, "b", 1) < 0) return 1;
  events("second line");
  if (ftruncate(held, 1) < 0) return 1;
  events("shortened");
  close(held); events("closed");

  // Both the folder and the file are watched
  say("both", inotify_add_watch(all, "w/log", ALL));
  put("w/log", "x", O_APPEND); events("written");
  chmod("w/log", 0755); events("chmod");
  rename("w/log", "w/log2"); events("renamed");
  put("w/other", "x", O_CREAT); events("another file");
  rename("w/other", "w/log2"); events("replaced");
  unlink("w/log2"); events("deleted");

  // Folders around a watched one are renamed and moved
  mkdir("w/p", 0755); mkdir("w/p/q", 0755); mkdir("w/p/q/r", 0755);
  say("deep", inotify_add_watch(all, "w/p/q/r", ALL)); events("made before");
  rename("w/p/q", "w/p/s"); put("w/p/s/r/1", "x", O_CREAT); events("the one around it renamed");
  rename("w/p", "outside/p"); events("moved out");
  put("outside/p/s/r/2", "x", O_CREAT); events("file there");
  rename("outside/p/s/r/2", "w/2"); events("moved from there");
  chmod("w/p", 0755); chmod("outside/p/s/r", 0711); events("chmod of the folder");
  unlink("w/2"); events("deleted");
  unlink("outside/p/s/r/1"); rmdir("outside/p/s/r"); events("deleted there");

  // One event, and then no more
  say("once", inotify_add_watch(all, "outside", IN_CREATE | IN_ONESHOT));
  put("outside/1", "", O_CREAT); events("once");
  put("outside/2", "", O_CREAT); events("then nothing");

  // How much there is to read, and with too little room
  put("w/a name of more than sixteen letters", "", O_CREAT | O_EXCL);
  struct pollfd wait = {.fd = all, .events = POLLIN}; poll(&wait, 1, 1000);
  int size = 0; ioctl(all, FIONREAD, &size);
  printf("at least %d\n", size >= 64 ? 64 : size);
  say("too little room", read(all, small, sizeof small));
  int epoll = epoll_create1(0);
  struct epoll_event one = {.events = EPOLLIN}; epoll_ctl(epoll, EPOLL_CTL_ADD, all, &one);
  say("epoll", epoll_wait(epoll, &one, 1, 1000));
  events("long name");
  say("stop", inotify_rm_watch(all, 1)); events("stopped");
  put("w/b", "", O_CREAT); events("nothing more");

  // Another process changes something
  say("watch", inotify_add_watch(all, "w", IN_CREATE | IN_DELETE));
  pid_t child = fork();
  if (!child) { put("w/from a child", "x", O_CREAT); _exit(0); }
  waitpid(child, 0, 0); events("from a child");
  rename("w", "elsewhere"); unlink("elsewhere/b"); events("the folder is elsewhere");

  // Written slowly, and then renamed or deleted as soon as it's closed
  mkdir("slow", 0755); say("slow", inotify_add_watch(all, "slow", ALL));
  for (int is_deleted = 0; is_deleted < 2; is_deleted++) {
    held = open("slow/part", O_WRONLY | O_CREAT, 0644);
    for (int i = 0; i < 3; i++) { if (write(held, "text", 4) < 0) return 1; usleep(40000); }
    close(held);
    if (is_deleted) unlink("slow/part"); else rename("slow/part", "slow/whole");
    events(is_deleted ? "slowly, then deleted" : "slowly, then renamed");
  }

  // Faster than the clock of Windows' files ticks
  mkdir("quick", 0755); say("quick", inotify_add_watch(all, "quick", ALL));
  char name[20], to[20];
#define EACH(...) for (int i = 0; i < 100; i++) { snprintf(name, sizeof name, "quick/q%02d", i); __VA_ARGS__; }
  EACH(put(name, "x", O_CREAT); chmod(name, 0700)) counts("made with permissions");
  EACH(snprintf(to, sizeof to, "quick/r%02d", i); rename(name, to); rename(to, name); chmod(name, 0600)) counts("renamed with permissions");
  EACH(struct timespec times[2] = {{.tv_sec = i}, {.tv_nsec = UTIME_OMIT}}; utimensat(AT_FDCWD, name, times, 0)) counts("time of reading");
  EACH(put(name, "y", O_APPEND)) counts("appended");
  EACH(unlink(name)) counts("deleted");
  EACH(mkdir(name, 0755); chmod(name, 0700)) counts("folders");
  EACH(rmdir(name)) counts("folders deleted");
  for (int part = 0; part < 4; part++) if (!fork()) {
    EACH(if (i % 4 == part) { put(name, "x", O_CREAT); snprintf(to, sizeof to, "quick/r%02d", i); rename(name, to); chmod(to, 0700); rename(to, name); })
    _exit(0);
  }
  while (waitpid(-1, 0, 0) > 0);
  counts("four at once");
  EACH(unlink(name)) counts("deleted again");
  for (int part = 0; part < 4; part++) if (!fork()) {
    EACH(if (i % 4 == part) {
      int f = open(name, O_WRONLY | O_CREAT, 0644);
      if (write(f, "x", 1) < 0) _exit(1);
      usleep(12000 + i % 7 * 1000);
      if (write(f, "y", 1) < 0) _exit(1);
      close(f);
      if (i % 8 < 4) unlink(name); else { snprintf(to, sizeof to, "quick/r%02d", i); rename(name, to); }
    })
    _exit(0);
  }
  while (waitpid(-1, 0, 0) > 0);
  counts("four slow ones at once");

  // A child takes over, as in programs that go into the background
  int done[2];
  if (pipe(done)) return 1;
  if (!(child = fork())) { char c; close(done[1]); if (read(done[0], &c, 1)) return 1; events("heard by the child"); _exit(0); }
  close(done[0]); put("elsewhere/late", "x", O_CREAT); close(done[1]);
  waitpid(child, 0, 0);
  return 0;
}
