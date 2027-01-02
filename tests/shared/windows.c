// What programs with windows, and the libraries below them, ask of Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/vfs.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define PAGE 4096
#ifndef F_ADD_SEALS
#define F_ADD_SEALS 1033
#define F_GET_SEALS 1034
#endif
enum { KEEPS_SEALS = 1, KEEPS_SMALLER = 2, KEEPS_LARGER = 4, KEEPS_CONTENT = 8 };

static const char *how(long result) { return result < 0 ? strerror(errno) : "fine"; }
static int nameless(int flags) { int file = syscall(SYS_memfd_create, "pixels", flags); ftruncate(file, 2 * PAGE); return file; }

// Pictures go to the display server in files without a name, sealed so that they can't shrink under it.
static void seals(void) {
  int file = nameless(3), plain = nameless(1);
  printf("seals: %d, without permission %d\n", fcntl(file, F_GET_SEALS), fcntl(plain, F_GET_SEALS));
  printf("smaller and larger: %s", how(fcntl(file, F_ADD_SEALS, KEEPS_SMALLER | KEEPS_LARGER)));
  printf(", %s", how(ftruncate(file, PAGE)));
  printf(", %s", how(ftruncate(file, 3 * PAGE)));
  printf(", %d\n", fcntl(file, F_GET_SEALS));
  char *seen = mmap(0, 2 * PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
  strcpy(seen, "a picture");
  printf("content, while it's in memory: %s\n", how(fcntl(file, F_ADD_SEALS, KEEPS_CONTENT)));
  munmap(seen, 2 * PAGE);
  printf("and then: %s", how(fcntl(file, F_ADD_SEALS, KEEPS_CONTENT)));
  printf(", writing: %s", how(pwrite(file, "b", 1, 0)));
  printf(", mapping: %s\n", how(mmap(0, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0) == MAP_FAILED ? -1 : 0));
  char text[10];
  pread(file, text, 10, 0);
  printf("it has %s\n", text);
  printf("seals: %s", how(fcntl(file, F_ADD_SEALS, KEEPS_SEALS)));
  printf(", %s", how(fcntl(file, F_ADD_SEALS, KEEPS_SEALS)));
  printf(", without permission: %s\n", how(fcntl(plain, F_ADD_SEALS, KEEPS_SMALLER)));
  close(file);
  close(plain);
}

static void send_file(int to, int file) {
  char byte = 'f', room[CMSG_SPACE(sizeof(int))] = {0};
  struct iovec part = {&byte, 1};
  struct msghdr message = {.msg_iov = &part, .msg_iovlen = 1, .msg_control = room, .msg_controllen = sizeof room};
  struct cmsghdr *extra = CMSG_FIRSTHDR(&message);
  extra->cmsg_level = SOL_SOCKET, extra->cmsg_type = SCM_RIGHTS, extra->cmsg_len = CMSG_LEN(sizeof file);
  memcpy(CMSG_DATA(extra), &file, sizeof file);
  sendmsg(to, &message, 0);
}

static int take_file(int from) {
  char byte, room[CMSG_SPACE(sizeof(int))];
  struct iovec part = {&byte, 1};
  struct msghdr message = {.msg_iov = &part, .msg_iovlen = 1, .msg_control = room, .msg_controllen = sizeof room};
  int file = -1;
  if (recvmsg(from, &message, MSG_CMSG_CLOEXEC) == 1 && CMSG_FIRSTHDR(&message)) memcpy(&file, CMSG_DATA(CMSG_FIRSTHDR(&message)), sizeof file);
  return file;
}

// Two programs draw into the same memory, which one of them made and sent.
static void shares(void) {
  int ends[2];
  socketpair(AF_UNIX, SOCK_STREAM, 0, ends);
  if (!fork()) {
    int file = take_file(ends[1]);
    char *seen = mmap(0, 2 * PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    printf("the other program sees %s, and may close it: %d\n", seen + PAGE, fcntl(file, F_GETFD) == FD_CLOEXEC);
    strcpy(seen + PAGE, "blue");
    fflush(stdout);
    _exit(0);
  }
  int file = nameless(1);
  char *seen = mmap(0, 2 * PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
  strcpy(seen + PAGE, "red");
  send_file(ends[0], file);
  close(file);
  wait(0);
  printf("and it made that %s\n", seen + PAGE);
}

static void memory(void) {
  unsigned char there[4];
  char *four = mmap(0, 4 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  memset(four, 1, 4 * PAGE);
  printf("is it there: %s", how(mincore(four, 4 * PAGE, there)));
  printf(", %d", there[3] & 1);
  printf(", %s", how(mincore(four + 1, PAGE, there)));
  munmap(four + 2 * PAGE, PAGE);
  printf(", with a hole: %s\n", how(mincore(four, 4 * PAGE, there)));
  // Whoever wants a place that is free gets it, and nobody loses anything to such a wish.
  printf("the hole again: %d", mmap(four + 2 * PAGE, PAGE, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) == four + 2 * PAGE);
  printf(", and once more: %d", mmap(four + 2 * PAGE, PAGE, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) == four + 2 * PAGE);
  printf(", %d\n", four[PAGE] + four[2 * PAGE]);
  enum { ASK = 0, RUN = 8, JOIN = 16 };
  printf("order of memory: %d", (syscall(SYS_membarrier, ASK, 0, 0) & (RUN | JOIN)) == (RUN | JOIN));
  printf(", %s", how(syscall(SYS_membarrier, JOIN, 0, 0)));
  printf(", %s", how(syscall(SYS_membarrier, RUN, 0, 0)));
  printf(", %s\n", how(syscall(SYS_membarrier, 1 << 30, 0, 0)));
}

// Sound libraries have locks that lend their owner the priority of who waits.
static pthread_mutex_t lock;
static int count;
static void *counts(void *unused) { for (int i = 0; i < 20000; i++) { pthread_mutex_lock(&lock); count++; pthread_mutex_unlock(&lock); } return 0; }
static void *tries(void *unused) {
  struct timespec until;
  printf("busy: %s", strerror(pthread_mutex_trylock(&lock)));
  clock_gettime(CLOCK_REALTIME, &until);
  until.tv_nsec += 30000000;
  if (until.tv_nsec >= 1000000000) until.tv_nsec -= 1000000000, until.tv_sec++;
  printf(", after a while: %s\n", strerror(pthread_mutex_timedlock(&lock, &until)));
  return 0;
}
static void locks(void) {
  pthread_mutexattr_t kind;
  pthread_t all[4];
  pthread_mutexattr_init(&kind);
  printf("lends priority: %s\n", strerror(pthread_mutexattr_setprotocol(&kind, PTHREAD_PRIO_INHERIT)));
  pthread_mutexattr_settype(&kind, PTHREAD_MUTEX_ERRORCHECK);
  pthread_mutex_init(&lock, &kind);
  for (int i = 0; i < 4; i++) pthread_create(all + i, 0, counts, 0);
  for (int i = 0; i < 4; i++) pthread_join(all[i], 0);
  printf("%d of 80000\n", count);
  pthread_mutex_lock(&lock);
  printf("its own: %s\n", strerror(pthread_mutex_lock(&lock)));
  pthread_create(all, 0, tries, 0);
  pthread_join(all[0], 0);
  printf("given back: %s", strerror(pthread_mutex_unlock(&lock)));
  printf(", %s\n", strerror(pthread_mutex_unlock(&lock)));
}

// Browsers keep data of each thread behind this register, apart from what C has behind the other one.
static long behind(void) { long value; __asm__("movq %%gs:8, %0" : "=r"(value)); return value; }
static long behind_short(long at) { int value; __asm__("movl %%gs:(%k1), %0" : "=r"(value) : "r"(at)); return value; }
static void *other(void *data) { long own[2] = {0, (long)data}; syscall(SYS_arch_prctl, 0x1001, own); usleep(1000); return (void *)(behind() + behind_short(8)); }
static void registers(void) {
  long own[2] = {0, 7}, *read = 0;
  void *theirs;
  pthread_t thread;
  syscall(SYS_arch_prctl, 0x1001, own);
  pthread_create(&thread, 0, other, (void *)20);
  pthread_join(thread, &theirs);
  syscall(SYS_arch_prctl, 0x1004, &read);
  int status, child = fork();
  if (!child) _exit(behind());
  waitpid(child, &status, 0);
  printf("behind gs: %ld, %ld, %ld, %d, %d\n", behind(), behind_short(8), (long)theirs, read == own, WEXITSTATUS(status));
}

// systemd opens everything as a place first, looks at it, and then opens that through /proc.
static void places(void) {
  char name[64], text[256] = {0};
  struct stat about;
  struct statfs disk;
  int file = open("words", O_RDWR | O_CREAT, 0644);
  write(file, "some words", 10);
  lseek(file, 5, SEEK_SET);
  symlink("words", "link");
  int place = open("words", O_PATH), link = open("link", O_PATH | O_NOFOLLOW), proc = open("/proc", O_PATH | O_DIRECTORY);
  printf("a place: %s", how(read(place, text, 1)));
  printf(", %s", how(fchmod(place, 0600)));
  printf(", %s", how(syscall(452, place, "", 0600, AT_EMPTY_PATH)));
  sprintf(name, "/proc/self/fd/%d", place);
  int again = open(name, O_RDWR | O_CLOEXEC);
  printf(", opened: %ld %s\n", (long)read(again, text, 255), text);
  int folder = open(".", O_PATH);
  sprintf(name, "/proc/self/fd/%d", place);
  printf("through it: %s", how(chmod(name, 0600)));
  printf(", %s", how(truncate(name, 4)));
  sprintf(name, "/proc/self/fd/%d/words", folder);
  printf(", %s", how(stat(name, &about)));
  printf(" %ld", (long)about.st_size);
  printf(", %s", how(rename(name, "/proc/self/cwd/others")));
  printf(", %s\n", how(access("others", R_OK)));
  fstat(link, &about);
  memset(text, 0, 256);
  printf("a link: %d, %ld %s\n", S_ISLNK(about.st_mode), (long)readlinkat(link, "", text, 255), text);
  sprintf(name, "/proc/self/fdinfo/%d", file);
  FILE *info = fopen(name, "r");
  int at = -1, flags = -1;
  fscanf(info, "pos: %d flags: %o", &at, &flags);
  printf("open file: at %d, %o\n", at, flags & 3);
  printf("disks: %lx", statfs("/proc/self", &disk) ? 0 : (long)disk.f_type);
  printf(", %lx\n", fstatfs(proc, &disk) ? 0 : (long)disk.f_type);
}

int main(void) {
  setvbuf(stdout, 0, _IOLBF, 0);
  seals();
  shares();
  memory();
  locks();
  registers();
  places();
  return 0;
}
