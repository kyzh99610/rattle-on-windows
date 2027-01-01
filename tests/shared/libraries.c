// What ld.so and programs with shared libraries do: load them, unload them, and use them from threads and children.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <link.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

static char path[4096];
static int (*count)(void), *(*own_counter)(void), (*with)(int (*)(int), int), (*raw)(void), (*fails)(void);

static void *load(void) {
  void *library = dlopen(path, RTLD_NOW | RTLD_LOCAL);
  if (!library) { printf("dlopen: %s\n", dlerror()); exit(1); }
  *(void **)&count = dlsym(library, "count");
  *(void **)&own_counter = dlsym(library, "own_counter");
  *(void **)&with = dlsym(library, "with");
  *(void **)&raw = dlsym(library, "raw");
  *(void **)&fails = dlsym(library, "fails");
  return library;
}

static int twice(int x) { return 2 * x; }

static void *run(void *number) {
  long sum = 0;
  *own_counter() = 100 * (long)number;
  for (int i = 0; i < 1000; i++) sum += count() - i;
  return (void *)(sum * 10 + raw());
}

static int seen(struct dl_phdr_info *info, size_t size, void *list) {
  const char *name = strrchr(info->dlpi_name, '/');
  if (name && strstr(name, "own")) strcat(strcat(list, name), " ");
  return 0;
}

int main(int argc, char **argv) {
  setvbuf(stdout, 0, _IONBF, 0);
  if (argc > 1) { printf("again with %s\n", argv[1]); return 7; }
  ssize_t size = readlink("/proc/self/exe", path, sizeof path - 20);
  path[size] = 0;
  strcpy(strrchr(path, '/') + 1, "libown.so");

  void *library = load();
  printf("%d %d %d %d\n", count(), count(), with(twice, 20), raw());
  printf("errno %d\n", fails());
  printf("nothing: %d\n", dlsym(library, "nothing") == 0);
  Dl_info info;
  int is_known = dladdr((void *)count, &info) != 0;
  printf("dladdr %d %s\n", is_known, info.dli_sname);
  char names[1000] = "";
  dl_iterate_phdr(seen, names);
  printf("loaded: %s\n", names);

  pthread_t threads[8];
  long sums[8];
  for (long i = 0; i < 8; i++) pthread_create(&threads[i], 0, run, (void *)i);
  for (int i = 0; i < 8; i++) pthread_join(threads[i], (void **)&sums[i]);
  for (int i = 0; i < 8; i++) printf("%ld ", sums[i]);
  printf("\nmine: %d\n", count());

  fflush(stdout);
  pid_t child = fork();
  if (!child) { printf("child: %d %d\n", count(), raw()); _exit(with(twice, 3)); }
  int status;
  waitpid(child, &status, 0);
  printf("child ended with %d\n", WEXITSTATUS(status));
  if (!(child = fork())) { execl("/proc/self/exe", argv[0], "arguments", (char *)0); _exit(1); }
  waitpid(child, &status, 0);
  printf("ended with %d\n", WEXITSTATUS(status));

  // musl never unloads anything, so this looks only at what still works then.
  int saved = dup(1);
  freopen("/dev/null", "w", stdout);
  for (int i = 0; i < 100; i++) {
    dlclose(library);
    void *other = mmap(0, 1 << 16, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(other, 1, 1 << 16);
    library = load();
    if (raw() != 1 || with(twice, i) != 2 * i + 1) { dprintf(saved, "wrong after %d\n", i); return 1; }
    munmap(other, 1 << 16);
  }
  dprintf(saved, "loaded 100 times\n");
  _exit(0);
}
