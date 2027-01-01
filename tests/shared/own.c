// A library for the programs beside this one.
#include <errno.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <unistd.h>

__thread int counter = 5;
static __thread char many[20000];
static int *where;

__attribute__((constructor)) static void starts(void) { printf("library starts\n"); }
__attribute__((destructor)) static void ends(void) { printf("library ends\n"); }

int count(void) { many[counter]++; return counter++ + many[counter - 1]; }
int *own_counter(void) { return &counter; }
int with(int (*f)(int), int x) { return f(x) + 1; }
int raw(void) {
  long result;
  __asm__ volatile("syscall" : "=a"(result) : "a"(SYS_getppid) : "rcx", "r11", "memory");
  return result == getppid();
}
int fails(void) { errno = 0; return read(-1, where, 1) == -1 ? errno : 0; }
