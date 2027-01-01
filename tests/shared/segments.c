// Memory that processes share by a number.
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ipc.h>
#include <sys/shm.h>
#include <sys/wait.h>
#include <unistd.h>

#define SAY(what, call) do { errno = 0; long done = call; printf("%s: %s %s\n", what, done < 0 ? "-1" : "fine", done < 0 ? strerror(errno) : ""); } while (0)

static void tell(int id) {
  struct shmid_ds s;
  if (shmctl(id, IPC_STAT, &s)) { printf("about it: %s\n", strerror(errno)); return; }
  printf("about it: %zu bytes, %o, mine %d %d, by me %d, used by %d, times %d %d %d\n", s.shm_segsz, s.shm_perm.mode, s.shm_perm.uid == getuid(), s.shm_perm.gid == getgid(), s.shm_cpid == getpid(), (int)s.shm_nattch, s.shm_atime != 0, s.shm_dtime != 0, s.shm_ctime != 0);
}

int main(void) {
  setvbuf(stdout, 0, _IOLBF, 1 << 12);
  key_t key = 0x52000000 + getpid();
  SAY("find none", shmget(key, 100, 0600));
  SAY("make none", shmget(key, 0, IPC_CREAT | 0600));
  int id = shmget(key, 10000, IPC_CREAT | IPC_EXCL | 0640);
  printf("made %d\n", id >= 0);
  SAY("again", shmget(key, 10000, IPC_CREAT | IPC_EXCL | 0600));
  printf("the same %d\n", shmget(key, 100, IPC_CREAT | 0600) == id);
  SAY("too large", shmget(key, 20000, 0600));
  tell(id);
  char *a = shmat(id, 0, 0), *b = shmat(id, 0, SHM_RDONLY);
  strcpy(a + 5000, "here");
  printf("%s, last %d\n", b + 5000, b[12287]);
  tell(id);
  SAY("nowhere", shmdt(a + 4096));
  SAY("unknown", shmctl(12345678, IPC_STAT, 0));
  fflush(stdout);
  pid_t child = fork();
  if (!child) {
    tell(id);
    strcpy(a + 5000, "child");
    SAY("detach", shmdt(a));
    char *c = shmat(shmget(key, 1, 0), 0, 0);
    strcpy(c + 6000, "by key");
    tell(id);
    fflush(stdout);
    _exit(3);
  }
  int status;
  waitpid(child, &status, 0);
  printf("child ended with %d, %s, %s\n", WEXITSTATUS(status), b + 5000, b + 6000);
  tell(id);
  // It stays until the last one lets go.
  SAY("remove", shmctl(id, IPC_RMID, 0));
  tell(id);
  SAY("find none", shmget(key, 100, 0600));
  printf("still there: %s\n", a + 6000);
  SAY("detach", shmdt(a));
  SAY("detach", shmdt(b));
  tell(id);
  SAY("detach", shmdt(b));
  int own = shmget(IPC_PRIVATE, 4096, 0600), other = shmget(IPC_PRIVATE, 4096, 0600);
  printf("private: %d\n", own >= 0 && other >= 0 && own != other);
  shmctl(own, IPC_RMID, 0);
  shmctl(other, IPC_RMID, 0);
  tell(own);
}
