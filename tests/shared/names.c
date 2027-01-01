// Sockets that have the name of a file or one of their own, and open files that go through them.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

// Calls in the arguments of printf could run in any order.
#define SAY(what, call) do { errno = 0; long done = call; printf("%s: %ld %s\n", what, done, done < 0 ? strerror(errno) : ""); } while (0)

// Reads once, and then once more to see whether that was all.
static void read_all(const char *what, int s) {
  char text[100] = {0};
  long done = read(s, text, 99), more = read(s, text + 50, 49);
  printf("%s: %ld %s, then %ld\n", what, done, text, more);
}

// A name that isn't a file's is the same for all programs, so this adds who runs this one.
static int runner;

static socklen_t address(struct sockaddr_un *to, const char *name) {
  memset(to, 0, sizeof *to);
  to->sun_family = AF_UNIX;
  size_t size = strlen(name);
  memcpy(to->sun_path, name, size);
  if (name[0] == '@') { sprintf(to->sun_path + size, "%010d", runner); to->sun_path[0] = 0; return offsetof(struct sockaddr_un, sun_path) + size + 10; }
  return sizeof *to;
}

static int bound(int kind, const char *name) {
  struct sockaddr_un to;
  socklen_t size = address(&to, name);
  int s = socket(AF_UNIX, kind, 0), done = bind(s, (void *)&to, size);
  printf("bind %s: %d %s\n", name, done, done ? strerror(errno) : "");
  return s;
}

static int joined(int kind, const char *name) {
  struct sockaddr_un to;
  socklen_t size = address(&to, name);
  int s = socket(AF_UNIX, kind, 0), done = connect(s, (void *)&to, size);
  printf("connect %s: %d %s\n", name, done, done ? strerror(errno) : "");
  return s;
}

static void names(int s) {
  for (int peer = 0; peer < 2; peer++) {
    struct sockaddr_un a = {0};
    socklen_t size = sizeof a;
    char number[11];
    sprintf(number, "%010d", runner);
    int done = (peer ? getpeername : getsockname)(s, (void *)&a, &size);
    char *added = a.sun_path[0] ? 0 : strstr(a.sun_path + 1, number);
    if (added) *added = 0;
    if (done) printf("%s: %s\n", peer ? "peer" : "own", strerror(errno));
    else printf("%s: %d %d %c%s\n", peer ? "peer" : "own", a.sun_family, size, size > 2 && !a.sun_path[0] ? '@' : ' ', size > 2 ? a.sun_path + !a.sun_path[0] : "");
  }
}

static int ready(int s) { struct pollfd p = {s, POLLIN | POLLOUT | POLLRDHUP, 0}; poll(&p, 1, 0); return p.revents; }

static int option(int s, int name) { int value = -1; socklen_t size = 4; return getsockopt(s, SOL_SOCKET, name, &value, &size) ? -errno : value; }

static void send_files(int s, const char *text, int count, const int *files) {
  char room[CMSG_SPACE(sizeof(int) * 8)] = {0};
  struct iovec part = {(void *)text, strlen(text)};
  struct msghdr m = {.msg_iov = &part, .msg_iovlen = 1, .msg_control = room, .msg_controllen = CMSG_SPACE(sizeof(int) * count)};
  struct cmsghdr *c = CMSG_FIRSTHDR(&m);
  *c = (struct cmsghdr){.cmsg_level = SOL_SOCKET, .cmsg_type = SCM_RIGHTS, .cmsg_len = CMSG_LEN(sizeof(int) * count)};
  memcpy(CMSG_DATA(c), files, sizeof(int) * count);
  long done = sendmsg(s, &m, 0);
  printf("sent %ld %s\n", done, done < 0 ? strerror(errno) : "");
}

static int get_files(int s, int room_for, int *files, int flags) {
  char text[64] = {0}, room[CMSG_SPACE(sizeof(int) * 8)] = {0};
  struct iovec part = {text, 63};
  struct msghdr m = {.msg_iov = &part, .msg_iovlen = 1, .msg_control = room_for ? room : 0, .msg_controllen = room_for ? CMSG_SPACE(sizeof(int) * room_for) : 0};
  long done = recvmsg(s, &m, flags);
  int count = 0;
  for (struct cmsghdr *c = done < 0 ? 0 : CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c)) {
    printf("with %d %d %d\n", c->cmsg_level, c->cmsg_type, (int)c->cmsg_len);
    if (c->cmsg_type == SCM_RIGHTS) { count = (c->cmsg_len - CMSG_LEN(0)) / sizeof(int); memcpy(files, CMSG_DATA(c), count * sizeof(int)); }
    if (c->cmsg_type == SCM_CREDENTIALS) { struct ucred who; memcpy(&who, CMSG_DATA(c), sizeof who); printf("from me: %d, %d %d\n", who.pid == getpid(), who.uid == getuid(), who.gid == getgid()); }
  }
  printf("got %ld \"%s\", %d files, control %d, flags %x %s\n", done, text, count, done < 0 ? 0 : (int)m.msg_controllen, done < 0 ? 0 : m.msg_flags, done < 0 ? strerror(errno) : "");
  return count;
}

static void end(pid_t child) { int status; waitpid(child, &status, 0); printf("child ended with %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1); }

static void streams(const char *name) {
  printf("-- streams at %s\n", name);
  int server = bound(SOCK_STREAM, name);
  printf("ready %x\n", ready(server));
  joined(SOCK_STREAM, name);
  SAY("accept early", accept(server, 0, 0));
  SAY("listens", option(server, SO_ACCEPTCONN));
  SAY("listen", listen(server, 5));
  SAY("listens", option(server, SO_ACCEPTCONN));
  printf("kind %d, family %d\n", option(server, SO_TYPE), option(server, SO_DOMAIN));
  printf("ready %x\n", ready(server));
  bound(SOCK_STREAM, name);
  joined(SOCK_DGRAM, name);
  int client = joined(SOCK_STREAM, name);
  printf("ready %x %x\n", ready(server), ready(client));
  SAY("write before accept", write(client, "early", 5));
  struct sockaddr_un from;
  socklen_t size = sizeof from;
  int accepted = accept4(server, (void *)&from, &size, SOCK_NONBLOCK | SOCK_CLOEXEC);
  printf("accepted, from a name of %d, flags %x %x\n", size, fcntl(accepted, F_GETFL) & O_NONBLOCK, fcntl(accepted, F_GETFD));
  names(server); names(client); names(accepted);
  char text[100] = {0};
  SAY("read", read(accepted, text, 99));
  puts(text);
  SAY("read", read(accepted, text, 99));
  struct ucred who = {0};
  size = sizeof who;
  getsockopt(accepted, SOL_SOCKET, SO_PEERCRED, &who, &size);
  printf("peer is me: %d %d %d, %d\n", who.pid == getpid(), who.uid == getuid(), who.gid == getgid(), size);
  struct sockaddr_un again;
  socklen_t length = address(&again, name);
  SAY("connect again", connect(client, (void *)&again, length));
  close(client);
  printf("ready %x\n", ready(accepted));
  SAY("read", read(accepted, text, 99));
  SAY("write", send(accepted, "x", 1, MSG_NOSIGNAL));
  close(accepted);

  // Other processes come, write, and are gone before anybody looks.
  for (int i = 0; i < 3; i++) {
    pid_t child = fork();
    if (!child) { close(server); int s = socket(AF_UNIX, SOCK_STREAM, 0); int code = connect(s, (void *)&again, length); char c = 'a' + i; write(s, &c, 1); _exit(code ? 1 : 7); }
    end(child);
  }
  for (int i = 0; i < 3; i++) {
    int s = accept(server, 0, 0);
    read_all("from a child", s);
    close(s);
  }
  // A child answers.
  fflush(stdout);
  pid_t child = fork();
  if (!child) { int s = accept(server, 0, 0); char c; while (read(s, &c, 1) == 1) { c ^= 32; write(s, &c, 1); } _exit(3); }
  int s = joined(SOCK_STREAM, name);
  write(s, "hello", 5);
  memset(text, 0, 100);
  SAY("all", recv(s, text, 5, MSG_WAITALL));
  puts(text);
  shutdown(s, SHUT_WR);
  SAY("after", read(s, text, 5));
  end(child);
  // Nobody takes this one.
  int left = joined(SOCK_STREAM, name);
  close(server);
  SAY("left alone", read(left, text, 5));
  joined(SOCK_STREAM, name);
}

static void backlog(void) {
  puts("-- backlog");
  int server = bound(SOCK_STREAM, "full");
  listen(server, 1);
  struct sockaddr_un to;
  socklen_t size = address(&to, "full");
  for (int i = 0; i < 4; i++) { int s = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0); SAY("connect", connect(s, (void *)&to, size)); }
  pid_t child = fork();
  if (!child) { int s = socket(AF_UNIX, SOCK_STREAM, 0); _exit(connect(s, (void *)&to, size) ? 1 : 4); }
  usleep(50000);
  close(accept(server, 0, 0));
  end(child);
  close(server);
  unlink("full");
}

static void datagrams(const char *name, const char *other) {
  printf("-- datagrams at %s\n", name);
  int a = bound(SOCK_DGRAM, name), b = bound(SOCK_DGRAM, other), c = socket(AF_UNIX, SOCK_DGRAM, 0);
  struct sockaddr_un to, from;
  socklen_t size = address(&to, name), length = sizeof from;
  SAY("send to nobody", send(c, "x", 1, 0));
  SAY("send", sendto(b, "from b", 6, 0, (void *)&to, size));
  SAY("send", sendto(c, "from c, long", 12, 0, (void *)&to, size));
  printf("ready %x %x\n", ready(a), ready(c));
  char text[100] = {0};
  ssize_t got = recvfrom(a, text, 99, 0, (void *)&from, &length);
  printf("%zd %s, a name of %d\n", got, text, length);
  memset(text, 0, 100);
  length = sizeof from;
  got = recvfrom(a, text, 4, MSG_TRUNC, (void *)&from, &length);
  printf("%zd %s, a name of %d\n", got, text, length);
  SAY("nothing", recv(a, text, 9, MSG_DONTWAIT));
  joined(SOCK_STREAM, name);
  SAY("connect", connect(b, (void *)&to, size));
  names(b);
  SAY("send", send(b, "", 0, 0));
  SAY("empty", recv(a, text, 9, 0));
  size = address(&to, other);
  connect(a, (void *)&to, size);
  size = address(&to, name);
  SAY("from a stranger", sendto(c, "x", 1, 0, (void *)&to, size));
  close(a);
  SAY("gone", send(b, "x", 1, 0));
  SAY("gone", send(b, "x", 1, 0));
  close(b); close(c);
}

static void files(void) {
  puts("-- files");
  int pair[2], ends[2], got[8], opened = open("sent", O_RDWR | O_CREAT | O_TRUNC, 0600);
  socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
  pipe(ends);
  write(opened, "0123456789", 10);
  lseek(opened, 3, SEEK_SET);
  // To itself.
  send_files(pair[0], "two", 2, (int[]){opened, ends[1]});
  close(ends[1]);
  int count = get_files(pair[1], 4, got, MSG_CMSG_CLOEXEC);
  char text[20] = {0};
  SAY("from the same place", read(got[0], text, 2));
  printf("%s, closes %d\n", text, fcntl(got[0], F_GETFD));
  write(got[1], "pipe", 4);
  close(got[1]); close(got[0]);
  read_all("from the pipe", ends[0]);
  close(ends[0]);
  // What comes before and after them.
  write(pair[0], "before ", 7);
  send_files(pair[0], "with", 1, (int[]){opened});
  write(pair[0], " after", 6);
  get_files(pair[1], 1, got, 0); close(got[0]);
  get_files(pair[1], 1, got, 0);
  // More than there is room for, and none at all.
  send_files(pair[0], "three", 3, (int[]){opened, opened, opened});
  get_files(pair[1], 1, got, 0); close(got[0]);
  pipe(ends);
  send_files(pair[0], "lost", 1, (int[]){ends[1]});
  close(ends[1]);
  get_files(pair[1], 0, got, 0);
  SAY("the end", read(ends[0], text, 9));
  close(ends[0]);
  pipe(ends);
  send_files(pair[0], "only read", 1, (int[]){ends[1]});
  close(ends[1]);
  SAY("read", read(pair[1], text, 4));
  SAY("the end", read(ends[0], text + 9, 9));
  get_files(pair[1], 1, got, 0);
  close(ends[0]);
  // The other end closes with something still on its way.
  pipe(ends);
  send_files(pair[0], "never", 1, (int[]){ends[1]});
  close(ends[1]); close(pair[1]);
  SAY("the end", read(ends[0], text, 9));
  close(ends[0]); close(pair[0]);
  send_files(1000, "x", 1, (int[]){opened});
  socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair);
  send_files(pair[0], "x", 1, (int[]){1000});
  // The sender's process, user and group.
  setsockopt(pair[1], SOL_SOCKET, SO_PASSCRED, &(int){1}, 4);
  send_files(pair[0], "both", 1, (int[]){opened});
  count = get_files(pair[1], 8, got, 0);
  if (count) close(got[0]);
  close(pair[0]); close(pair[1]); close(opened);
}

static void between(void) {
  puts("-- between processes");
  int pair[2], got[8] = {0};
  char text[20] = {0};
  socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
  fflush(stdout);
  // A child opens things, passes them on, and is gone.
  pid_t child = fork();
  if (!child) {
    close(pair[0]);
    int file = open("sent", O_RDONLY), ends[2], more[2];
    pipe(ends);
    socketpair(AF_UNIX, SOCK_STREAM, 0, more);
    lseek(file, 5, SEEK_SET);
    write(ends[1], "in the pipe", 11);
    write(more[1], "in the pair", 11);
    send_files(pair[1], "abc", 3, (int[]){file, ends[0], more[0]});
    exit(5);
  }
  close(pair[1]);
  end(child);
  int count = get_files(pair[0], 8, got, 0);
  for (int i = 0; i < count; i++) { read_all("a gift", got[i]); close(got[i]); }
  close(pair[0]);

  // A child gets a pipe and a listening socket, and serves somebody with it.
  socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
  int server = bound(SOCK_STREAM, "@served"), ends[2];
  listen(server, 5);
  pipe(ends);
  fflush(stdout);
  child = fork();
  if (!child) {
    close(pair[0]); close(server); close(ends[0]); close(ends[1]);
    int count = get_files(pair[1], 8, got, 0);
    write(got[1], "ready", 5);
    int s = accept(got[0], 0, 0);
    write(s, "served", 6);
    fflush(stdout);
    _exit(count);
  }
  close(pair[1]);
  send_files(pair[0], "serve", 2, (int[]){server, ends[1]});
  close(server); close(ends[1]);
  SAY("read", read(ends[0], text, 19));
  puts(text);
  int s = joined(SOCK_STREAM, "@served");
  read_all("from the server", s);
  end(child);
  close(s); close(pair[0]); close(ends[0]);

  // Several processes have the same end, and any of them may read.
  socketpair(AF_UNIX, SOCK_STREAM, 0, pair);
  pid_t idle = fork();
  if (!idle) { close(pair[0]); char c; usleep(100000); close(pair[1]); _exit(0); }
  child = fork();
  if (!child) { close(pair[0]); usleep(150000); int count = get_files(pair[1], 8, got, 0); int fine = read(got[0], text, 4); fflush(stdout); _exit(count * 10 + fine); }
  close(pair[1]);
  int file = open("sent", O_RDONLY);
  send_files(pair[0], "any", 1, (int[]){file});
  fflush(stdout);
  end(idle); end(child);
  close(pair[0]); close(file);
}

static void waiting(void) {
  puts("-- waiting");
  int server = bound(SOCK_STREAM, "@wait"), e = epoll_create1(0);
  listen(server, 5);
  epoll_ctl(e, EPOLL_CTL_ADD, server, &(struct epoll_event){.events = EPOLLIN | EPOLLET, .data.fd = 1});
  fflush(stdout);
  for (int i = 0; i < 2; i++) {
    pid_t child = fork();
    if (!child) { usleep(50000); struct sockaddr_un to; socklen_t size = address(&to, "@wait"); int s = socket(AF_UNIX, SOCK_STREAM, 0); int code = connect(s, (void *)&to, size); char c; read(s, &c, 1); _exit(code + c); }
    struct epoll_event found;
    int count = epoll_wait(e, &found, 1, 5000);
    printf("%d %x\n", count, found.events);
    int s = accept(server, 0, 0);
    write(s, "\x09", 1);
    end(child);
    close(s);
  }
  SAY("nothing", epoll_wait(e, &(struct epoll_event){0}, 1, 20));
  // Another thread or process that stops a server wakes it up.
  shutdown(server, SHUT_RDWR);
  SAY("accept", accept(server, 0, 0));
  close(server); close(e);
}

int main(void) {
  setvbuf(stdout, 0, _IOLBF, 1 << 12);
  umask(022);
  runner = getpid();
  streams("stream.sock");
  struct stat s;
  printf("%o\n", lstat("stream.sock", &s) ? 0 : s.st_mode);
  chmod("stream.sock", 0700);
  printf("%o\n", stat("stream.sock", &s) ? 0 : s.st_mode);
  SAY("open", open("stream.sock", O_RDWR));
  bound(SOCK_STREAM, "stream.sock");
  SAY("unlink", unlink("stream.sock"));
  joined(SOCK_STREAM, "stream.sock");
  close(open("plain", O_CREAT | O_WRONLY, 0600));
  joined(SOCK_STREAM, "plain");
  bound(SOCK_STREAM, "nowhere/x");
  streams("@stream");
  backlog();
  datagrams("a.sock", "b.sock");
  datagrams("@a", "@b");
  int s1 = socket(AF_UNIX, SOCK_DGRAM, 0);
  struct sockaddr_un any = {.sun_family = AF_UNIX}, its;
  socklen_t size = sizeof its;
  SAY("any name", bind(s1, (void *)&any, 2));
  getsockname(s1, (void *)&its, &size);
  printf(" %d %d\n", size, its.sun_path[0]);
  SAY("wrong", socket(AF_UNIX, 9, 0));
  SAY("wrong", socket(AF_UNIX, SOCK_STREAM, 7));
  files();
  between();
  waiting();
}
