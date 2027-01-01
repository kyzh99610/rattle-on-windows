// What ld.so, garbage collectors and compilers inside of programs ask of memory.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#include <fcntl.h>
#include <signal.h>
#include <setjmp.h>

static sigjmp_buf back;
static void caught(int signal) { siglongjmp(back, signal); }
// Whether something can be read, written or run.
static const char *can(char *at, int is_code) {
  static char all[8][4];
  static int next;
  char *text = all[next++ % 8];
  memset(text, '-', 3);
  if (!sigsetjmp(back, 1)) { *(volatile char *)at; text[0] = 'r'; }
  if (!sigsetjmp(back, 1)) { *(volatile char *)at = *(volatile char *)at; text[1] = 'w'; }
  if (is_code && !sigsetjmp(back, 1)) { text[2] = ((int (*)(void))at)() == 42 ? 'x' : '?'; }
  return text;
}
static const unsigned char answer[] = {0xb8, 42, 0, 0, 0, 0xc3};

int main(void) {
  const size_t page = 4096, all = 1ul << 36;
  signal(SIGSEGV, caught);
  signal(SIGBUS, caught);

  char *big = mmap(0, all, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
  printf("reserved: %d, %s\n", big != MAP_FAILED, can(big + all / 2, 0));
  printf("%d ", mprotect(big + page, page, PROT_READ | PROT_WRITE));
  printf("%s %s\n", can(big + page, 0), can(big + 2 * page, 0));
  big[page] = 7;
  printf("%d ", mmap(big + 2 * page, page, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) == big + 2 * page);
  printf("%s %d\n", can(big + 2 * page, 0), big[page]);
  mprotect(big + page, page, PROT_NONE);
  mprotect(big + page, page, PROT_READ);
  printf("kept: %d\n", big[page]);
  mmap(big + page, page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
  printf("new: %d\n", big[page]);

  char *code = mmap(0, 16 * page, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  memcpy(code, answer, sizeof answer);
  printf("code: %s\n", can(code, 1));
  printf("%d ", madvise(code, 16 * page, MADV_DONTNEED));
  printf("empty: %d ", code[0]);
  memcpy(code, answer, sizeof answer);
  printf("%s ", can(code, 1));
  mprotect(code, page, PROT_READ | PROT_EXEC);
  printf("%s ", can(code, 1));
  mprotect(code, page, PROT_READ);
  printf("%d\n", sigsetjmp(back, 1) ? -1 : ((int (*)(void))code)());

  // Parts of a file over other memory.
  int file = open("memory.bin", O_RDWR | O_CREAT | O_TRUNC, 0600);
  for (int i = 0; i < 3 * (int)page + 100; i++) { char c = 'a' + i / page; if (write(file, &c, 1) != 1) return 1; }
  char *there = mmap(big + 8 * page, 4 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_FIXED, file, page);
  printf("file: %d %c%c%c %d %d\n", there == big + 8 * page, there[0], there[page], there[2 * page], there[2 * page + 99], there[2 * page + 100]);
  there[0] = 'X';
  char c;
  pread(file, &c, 1, page);
  printf("file has %c\n", c);
  if (!fork()) { there[1] = 'Y'; _exit(there[0] == 'X' && big[page] == 0 && can(big + 100 * page, 0)[0] == '-' ? 5 : 6); }
  int status;
  wait(&status);
  printf("child: %d, %c\n", WEXITSTATUS(status), there[1]);
  printf("%d %s\n", munmap(big, all), can(big + page, 0));
  close(file);
  unlink("memory.bin");

  // C libraries find the first thread's stack in /proc.
  pthread_attr_t about;
  void *low;
  size_t size;
  pthread_getattr_np(pthread_self(), &about);
  pthread_attr_getstack(&about, &low, &size);
  printf("on the stack: %d\n", (char *)&about > (char *)low && (char *)&about < (char *)low + size);
  return 0;
}
