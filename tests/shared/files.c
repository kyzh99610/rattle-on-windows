// Links, permissions and names of files, as in a Linux system that a package manager fills.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void say(const char *what, long result) { printf("%s: %ld %s\n", what, result, result < 0 ? strerror(errno) : ""); }
static void about(const char *name) {
  struct stat s;
  char text[200];
  if (lstat(name, &s)) { printf("%s: %s\n", name, strerror(errno)); return; }
  ssize_t size = readlink(name, text, sizeof text);
  printf("%s: %o, %ld%s%.*s, ", name, s.st_mode, S_ISDIR(s.st_mode) ? 0 : (long)s.st_size, size < 0 ? "" : " -> ", size < 0 ? 0 : (int)size, text);
  printf("%s\n", stat(name, &s) ? strerror(errno) : S_ISDIR(s.st_mode) ? "a folder" : "a file");
}
static void put(const char *name, const char *text) {
  FILE *f = fopen(name, "w");
  if (!f) { printf("%s: %s\n", name, strerror(errno)); return; }
  fputs(text, f);
  fclose(f);
}
static int order(const struct dirent **a, const struct dirent **b) { return strcmp((*a)->d_name, (*b)->d_name); }
static void list(const char *name) {
  struct dirent **all;
  int count = scandir(name, &all, 0, order);
  printf("%s:", name);
  for (int i = 0; i < count; i++) printf(" %s/%d", all[i]->d_name, all[i]->d_type);
  printf("\n");
}

int main(void) {
  umask(022);
  say("mkdir", mkdir("usr", 0755));
  say("mkdir", mkdir("usr/lib", 0700));
  put("usr/lib/x.so.1", "hello");
  say("symlink", symlink("usr/lib", "lib"));
  say("symlink", symlink("x.so.1", "lib/x.so"));
  say("symlink", symlink("../usr/lib/../lib/x.so", "usr/y"));
  say("symlink", symlink("nowhere", "broken"));
  say("symlink", symlink("loop", "loop"));
  say("symlink again", symlink("other", "lib"));
  about("lib"); about("lib/x.so"); about("usr/y"); about("broken"); about("loop"); about("lib/"); about("lib/x.so/"); about("lib/../lib"); about("loop/x"); about("broken/x");
  list("."); list("lib"); list("usr");

  say("open", open("lib/x.so", O_RDONLY | O_NOFOLLOW));
  say("open a folder", open("lib", O_RDONLY | O_DIRECTORY | O_NOFOLLOW));
  say("mkdir on a link", mkdir("lib", 0755));
  say("mkdir on a broken link", mkdir("broken", 0755));
  say("open new", open("broken", O_WRONLY | O_CREAT | O_EXCL, 0644));
  int made = open("broken", O_WRONLY | O_CREAT, 0640);
  say("through a broken link", made >= 0 ? 0 : -1);
  close(made);
  about("nowhere"); about("broken");
  char *real = realpath("usr/y", 0);
  printf("realpath %s\n", real ? strrchr(real, '/') : strerror(errno));
  say("rmdir a link", rmdir("lib"));
  say("rename", rename("usr/y", "z"));
  say("rename over", rename("z", "broken"));
  about("broken"); about("nowhere");
  say("unlink", unlink("lib/x.so"));
  about("usr/lib/x.so.1");
  say("unlink", unlink("lib"));
  about("usr/lib");
  int here = open("usr/lib", O_RDONLY | O_DIRECTORY);
  say("linkat", linkat(here, "x.so.1", here, "hard", 0));
  say("symlinkat", symlinkat("hard", here, "soft"));
  struct stat s;
  say("fstatat", fstatat(here, "soft", &s, AT_SYMLINK_NOFOLLOW));
  printf("%o\n", s.st_mode);
  say("unlinkat", unlinkat(here, "soft", 0) + unlinkat(here, "hard", 0));

  put("tool", "#!/bin/sh\n");
  const int modes[] = {0755, 0644, 0400, 04755, 01777, 0, 0600};
  for (int i = 0; i < 7; i++) { chmod("tool", modes[i]); stat("tool", &s); printf("%o%s ", s.st_mode, access("tool", X_OK) ? "" : " runs"); }
  close(open("secret", O_CREAT | O_WRONLY, 0600)); stat("secret", &s); printf("%o ", s.st_mode);
  umask(077);
  close(open("umask", O_CREAT | O_WRONLY, 0666)); stat("umask", &s); printf("%o ", s.st_mode);
  mkdir("shared", 0777); stat("shared", &s); printf("%o ", s.st_mode);
  chmod("shared", 01777); stat("shared", &s); printf("%o\n", s.st_mode);
  rmdir("shared");

  const char *names[] = {"libc6:amd64.list", "what?", "a*b", "ends.", "ends ", "\"quoted\"", "<a|b>"};
  for (int i = 0; i < 7; i++) put(names[i], names[i]);
  list(".");
  for (int i = 0; i < 7; i++) { int f = open(names[i], O_RDONLY); char text[50]; ssize_t size = read(f, text, 50); printf("%.*s ", (int)size, text); close(f); if (unlink(names[i])) printf("! "); }
  printf("\n");
  list(".");
  return 0;
}
