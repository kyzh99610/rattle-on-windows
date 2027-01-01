// Makes random system calls and prints each answer. The same file runs on Linux and on rattle-win, and what it prints
// has to be the same. It needs no C library: gcc -O1 -static-pie -fPIE -nostdlib -ffreestanding -fno-stack-protector
//
//     random_calls SEED STEPS [GROUPS]
//
// GROUPS picks what it does: f for files, p for pipes and waiting, m for memory, s for sockets, x for signals.

typedef unsigned long u64; typedef long i64; typedef unsigned int u32; typedef unsigned short u16; typedef unsigned char u8;

static i64 call(i64 n, i64 a, i64 b, i64 c, i64 d, i64 e, i64 f) {
    register i64 r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    i64 result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define C(n, ...) PICK(n, ##__VA_ARGS__, 0, 0, 0, 0, 0, 0)
#define PICK(n, a, b, c, d, e, f, ...) call(n, (i64)(a), (i64)(b), (i64)(c), (i64)(d), (i64)(e), (i64)(f))

void *memset(void *to, int value, u64 size) { u8 *p = to; while (size--) *p++ = value; return to; }
void *memcpy(void *to, const void *from, u64 size) { u8 *p = to; const u8 *q = from; while (size--) *p++ = *q++; return to; }

// Everything is printed at the end, since a full pipe or another file could stand at any number.
static char text[1 << 22]; static u64 used;
static void put(char c) { if (used < sizeof text) text[used++] = c; }
static void say(const char *s) { while (*s) put(*s++); }
static void number(i64 n) { char d[24]; int i = 0; u64 v = n < 0 ? -n : n; if (n < 0) put('-'); do d[i++] = '0' + v % 10; while (v /= 10); while (i) put(d[--i]); }
static void octal(u64 v) { char d[24]; int i = 0; do d[i++] = '0' + v % 8; while (v /= 8); put('0'); while (i) put(d[--i]); }
static void one(const char *name, i64 value) { put(' '); say(name); put(' '); number(value); }

static u64 state;
static u64 next(void) { state ^= state << 13; state ^= state >> 7; state ^= state << 17; return state * 0x2545f4914f6cdd1dul >> 20; }
static u64 below(u64 n) { return next() % n; }
static u64 hash(const u8 *p, i64 size) { u64 h = 1469598103934665603ul; for (i64 i = 0; i < size; i++) h = (h ^ p[i]) * 1099511628211ul; return h >> 40; }

static char lengthy[300];
// No pointers in here: nobody would move them to where the program is.
static const char names[][12] = {"a", "b", "c", "d", "d/x", "d/y", "e", "e/z", "e/d", "e/d/x", "nope/x", "a/x", "", ".", "d/..", "d/../a", "./b", "e//z", "d/", "a/", "/dev/null", "/dev/zero", "/dev/full", "LONG"};
static const char *name(void) { const char *n = names[below(below(3) ? 10 : sizeof names / sizeof *names)]; put(' '); put('"'); say(n); put('"'); return n[0] == 'L' ? lengthy : n; }
static i64 fd(void) { i64 n = below(12) ? 3 + below(11) : below(2) ? -1 : 77; put(' '); number(n); return n; }
static u8 data[70000], more[70000];
static u64 size(void) { static const u64 all[] = {0, 1, 2, 7, 8, 100, 4095, 4096, 4097, 20000, 65536}; u64 n = all[below(below(3) ? 7 : 11)]; one("size", n); return n; }
static i64 place(void) { static const i64 all[] = {0, 1, 5, 100, 4096, 5000, 70000, -1}; i64 n = all[below(8)]; one("at", n); return n; }
static void *fill(u64 n) { u8 k = next(); for (u64 i = 0; i < n; i++) data[i] = k + i * 7 + (i >> 8); return data; }

static i64 answer(i64 result) { say(" = "); number(result); return result; }
static void got(i64 result) {
    // What a signal says about its sender isn't the same twice.
    for (i64 i = 0, pid = C(39); i + 128 <= result; i += 128) { u32 *s = (u32 *)(more + i); if (s[3] == pid) s[3] = s[4] = 0; }
    if (answer(result) > 0) one("data", hash(more, result));
}

// What programs look at in a file's description, except for what belongs to each system.
static void describe(i64 result, u64 *s) {
    if (answer(result)) return;
    u32 mode = *(u32 *)((u8 *)s + 24);
    say(" kind "); octal(mode >> 12);
    if (mode >> 12 == 8) { one("size", s[6]); one("links", s[2]); one("blocks", s[8] >= (s[6] + 511) / 512 || s[8] * 512 < s[6] ? 0 : 0); }
}

static u64 open_flags(void) {
    static const u32 extra[] = {0100, 0100, 0100, 0200, 01000, 02000, 04000, 0200000, 0400000, 010000000, 02000000};
    u64 flags = below(4) == 3 ? 2 : below(3);
    for (int i = below(4); i; i--) flags |= extra[below(11)];
    say(" flags "); octal(flags);
    return flags;
}

static void folder(i64 n) {
    // Each system has its own order, so this adds up what it finds.
    u64 sum = 0, count = 0; i64 r = C(8, n, 0, 0);
    while ((r = C(217, n, more, 4096)) > 0) for (i64 at = 0; at < r; at += *(u16 *)(more + at + 16)) {
        char *s = (char *)more + at + 19; i64 length = 0; while (s[length]) length++;
        sum += hash((u8 *)s, length) * 31 + more[at + 18]; count++;
    }
    answer(r); one("entries", count); one("sum", sum & 0xffffff);
}

static void files(void) {
    u64 n, k, vectors[6], stat[32]; const char *s, *t; i64 a, b; i64 offsets[2];
    memset(stat, 0, sizeof stat);
    switch (below(38)) {
    case 0: case 1: case 2: case 3: case 4: say("open"); s = name(); n = open_flags(); answer(C(2, s, n, 0644)); break;
    case 5: case 6: case 7: say("read"); a = fd(); n = size(); got(C(0, a, more, n)); break;
    case 8: case 9: case 10: say("write"); a = fd(); n = size(); answer(C(1, a, fill(n), n)); break;
    case 11: say("pread"); a = fd(); n = size(); b = place(); got(C(17, a, more, n, b)); break;
    case 12: say("pwrite"); a = fd(); n = size(); b = place(); answer(C(18, a, fill(n), n, b)); break;
    case 13: case 14: say("seek"); a = fd(); b = place(); k = below(4); k += k == 3 ? 2 : 0; one("from", k); answer(C(8, a, b, k)); break;
    case 15: say("truncate"); a = fd(); b = place(); answer(C(77, a, b)); break;
    case 16: case 17: say("fstat"); a = fd(); describe(C(5, a, stat), stat); break;
    case 18: say("stat"); s = name(); describe(C(4, s, stat), stat); break;
    case 19: say("mkdir"); answer(C(83, name(), 0755)); break;
    case 20: say("rmdir"); answer(C(84, name())); break;
    case 21: say("unlink"); answer(C(87, name())); break;
    case 22: say("rename"); s = name(); t = name(); answer(C(82, s, t)); break;
    case 23: say("link"); s = name(); t = name(); answer(C(86, s, t)); break;
    case 24: say("list"); a = fd(); folder(a); break;
    case 25: say("readv"); a = fd(); vectors[0] = (u64)more; vectors[1] = size(); vectors[2] = (u64)more + vectors[1]; vectors[3] = below(50); got(C(19, a, vectors, vectors[1] > 65536 - 50 ? 1 : 2)); break;
    case 26: say("writev"); a = fd(); fill(70000); vectors[0] = (u64)data; vectors[1] = size(); vectors[2] = (u64)data + 9; vectors[3] = below(50); answer(C(20, a, vectors, 2)); break;
    case 27: say("sendfile"); a = fd(); b = fd(); n = size(); k = below(2); offsets[0] = k ? place() : 0; answer(C(40, a, b, k ? offsets : 0, n)); if (k) one("then", offsets[0]); break;
    case 28: say("copy_file_range"); a = fd(); b = fd(); n = size(); answer(C(326, a, 0, b, 0, n, 0)); break;
    case 29: say("access"); s = name(); k = below(8); one("mode", k); answer(C(21, s, k & 6)); break;
    case 30: say("fsync"); answer(C(74, fd())); break;
    case 31: say("renameat2"); s = name(); t = name(); k = below(2) * (1 + 7 * below(2)); one("flags", k); answer(C(316, -100, s, -100, t, k)); break;
    case 32: say("openat"); a = fd(); s = name(); n = open_flags(); answer(C(257, a, s, n, 0644)); break;
    case 33: say("unlinkat"); a = fd(); s = name(); k = below(2) * 0x200; one("flags", k); answer(C(263, a, s, k)); break;
    case 34: say("fallocate"); a = fd(); k = below(3); one("mode", k); b = place(); n = size(); answer(C(285, a, k, b, n)); break;
    case 35: say("truncate path"); s = name(); b = place(); answer(C(76, s, b)); break;
    case 36: say("memfd"); answer(C(319, "m", below(2))); break;
    case 37: say("times"); s = name(); { i64 t[4] = {1000000 + below(1000), 0, 2000000 + below(1000), 500}; a = C(280, -100, s, t, 0); answer(a); if (!a && !C(4, s, stat) && *(u32 *)((u8 *)stat + 24) >> 12 != 2) { one("read", stat[9] - t[0]); one("written", stat[11] - t[2]); } } break;
    }
}

// Used by all groups: numbers, and what each of them is ready for.
static u32 events(void) { static const u32 all[] = {1, 4, 5, 0x2001, 0x80000001, 0x80000005, 0x40000001, 0, 2}; u32 e = all[below(9)]; say(" events "); octal(e); return e; }
static void numbers(void) {
    i64 a, b, n; u64 k; int pair[2] = {0, 0}; u8 event[16 * 12];
    switch (below(26)) {
    case 0: case 1: say("close"); answer(C(3, fd())); break;
    case 2: say("dup"); answer(C(32, fd())); break;
    case 3: say("dup2"); a = fd(); b = 3 + below(11); one("to", b); answer(C(33, a, b)); break;
    case 4: say("dup3"); a = fd(); b = 3 + below(11); one("to", b); k = below(3) == 2 ? 1 : below(2) * 02000000; one("flags", k); answer(C(292, a, b, k)); break;
    case 5: say("fcntl dup"); a = fd(); b = 3 + below(11); one("from", b); answer(C(72, a, below(2) ? 0 : 1030, b)); break;
    case 6: say("fcntl get"); a = fd(); k = 1 + 2 * below(2); one("what", k); answer(C(72, a, k) & ~0100000ul); break;
    case 7: say("fcntl close"); a = fd(); k = below(2); one("on", k); answer(C(72, a, 2, k)); break;
    case 8: say("fcntl status"); a = fd(); k = 04000 | below(2) * 02000; one("to", k); answer(C(72, a, 4, k)); break;
    case 9: case 10: say("pipe"); k = 04000 | below(2) * 02000000 | (below(5) ? 0 : 040000); octal(k); answer(C(293, pair, k)); one("read", pair[0]); one("write", pair[1]); break;
    case 11: say("socketpair"); k = (below(3) ? 1 : below(2) ? 2 : 5); one("kind", k); answer(C(53, 1, k | 04000, 0, pair)); one("one", pair[0]); one("two", pair[1]); break;
    case 12: say("eventfd"); a = below(5); k = 04000 | below(2); one("from", a); one("flags", k); answer(C(290, a, k)); break;
    case 13: say("timerfd"); answer(C(283, 1, 04000)); break;
    case 14: say("timer"); a = fd(); { u64 t[4] = {0, 0, below(2) * 1000000, 0}, old[4] = {9, 9, 9, 9}; one("in", t[2]); a = C(286, a, 0, t, old); answer(a); if (!a) { one("every", old[0]); one("left", (old[2] + 5) / 10); } } break;
    case 15: say("epoll"); answer(C(291, 0)); break;
    case 16: case 17: case 18: say("epoll_ctl"); a = fd(); k = 1 + below(3); one("op", k); b = fd(); *(u32 *)event = events(); *(u64 *)(event + 4) = below(100); answer(C(233, a, k, b, event)); break;
    case 19: case 20: say("epoll_wait"); a = fd(); n = C(232, a, event, 16, 0); answer(n); { u64 sum = 0; for (i64 i = 0; i < n; i++) sum += *(u32 *)(event + 12 * i) * 1009ul + *(u64 *)(event + 12 * i + 4); if (n > 0) one("sum", sum); } break;
    case 21: case 22: say("poll"); { int list[8]; for (int i = 0; i < 4; i++) { list[2 * i] = fd(); list[2 * i + 1] = events() & 0x203f; } answer(C(7, list, 4, 0)); for (int i = 0; i < 4; i++) { put(' '); octal((u32)list[2 * i + 1] >> 16); } } break;
    case 23: say("select"); { u64 sets[3] = {next() & 0x3ff8, next() & 0x3ff8, next() & 0x3ff8}, time[2] = {0, 0}; for (int i = 0; i < 3; i++) for (int j = 3; j < 14; j++) if (sets[i] >> j & 1 && C(72, j, 1) < 0 && below(20)) sets[i] &= ~(1ul << j); for (int i = 0; i < 3; i++) { put(' '); octal(sets[i]); } answer(C(23, 14, sets, sets + 1, sets + 2, time)); for (int i = 0; i < 3; i++) { put(' '); octal(sets[i]); } } break;
    case 24: say("unread"); { int count = -7; a = fd(); answer(C(16, a, 0x541b, &count)); one("count", count); } break;
    case 25: say("close_range"); a = 10 + below(5); k = below(2) * 4; one("from", a); one("flags", k); answer(C(436, a, 20, k)); break;
    }
}

static void pipes(void) {
    i64 a, b; u64 n, k;
    switch (below(16)) {
    case 0: case 1: case 2: case 3: say("read"); a = fd(); n = size(); got(C(0, a, more, n)); break;
    case 4: case 5: case 6: case 7: say("write"); a = fd(); n = size(); answer(C(1, a, fill(n), n)); break;
    case 8: say("tee"); a = fd(); b = fd(); n = size(); answer(C(276, a, b, n, 2)); break;
    case 9: say("splice"); a = fd(); b = fd(); n = size(); answer(C(275, a, 0, b, 0, n, 2)); break;
    case 10: say("shutdown"); a = fd(); k = below(4); one("how", k); answer(C(48, a, k)); break;
    case 11: say("send"); a = fd(); n = size(); answer(C(44, a, fill(n), n, 0x4040, 0, 0)); break;
    case 12: say("receive"); a = fd(); n = size(); k = 0x40 | below(2) * 2 | below(3) / 2 * 0x20; one("flags", k); a = C(45, a, more, n, k, 0, 0); answer(a); if (a > 0) one("data", hash(more, a < (i64)n ? a : (i64)n)); break;
    case 13: say("pipe size"); a = fd(); answer(C(72, a, 1032, 0)); break;
    case 14: say("set pipe size"); a = fd(); k = 4096ul << below(6); one("to", k); answer(C(72, a, 1031, k)); break;
    case 15: { u64 stat[32]; memset(stat, 0, sizeof stat); say("fstat"); a = fd(); describe(C(5, a, stat), stat); } break;
    }
}

static struct { u8 *at; u64 pages; } maps[8];
static void memory(void) {
    u64 i = below(8), n = 1 + below(20), k, from, count; i64 r; u8 *at = maps[i].at;
    one("map", i);
    if (!at) {
        k = below(4) ? 3 : 0; say(" new"); one("pages", n); one("rights", k); r = C(9, 0, n << 12, k, 0x22, -1, 0);
        if (r > 0) { maps[i].at = (u8 *)r; maps[i].pages = n; if (k == 0) C(10, r, n << 12, 3); u64 sum = 0; for (u64 j = 0; j < n << 12; j += 512) sum |= *(u64 *)(r + j); one("empty", sum == 0); } else answer(r);
        return;
    }
    from = below(maps[i].pages); count = 1 + below(maps[i].pages - from);
    switch (below(6)) {
    case 0: case 1: say(" write"); one("from", from); for (u64 j = 0; j < count << 12; j += 8) *(u64 *)(at + (from << 12) + j) = next(); break;
    case 2: say(" read"); one("data", hash(at, maps[i].pages << 12)); break;
    case 3: say(" forget"); one("from", from); one("pages", count); answer(C(28, at + (from << 12), count << 12, 4)); break;
    case 4: say(" resize"); one("pages", n); r = C(25, at, maps[i].pages << 12, n << 12, 1); if (r > 0) { maps[i].at = (u8 *)r; maps[i].pages = n; say(" moved or not"); } else answer(r); break;
    case 5: say(" free"); one("pages", count); if (from == 0 && count < maps[i].pages) { answer(C(11, at, count << 12)); maps[i].at += count << 12; maps[i].pages -= count; } else { answer(C(11, at, maps[i].pages << 12)); maps[i].at = 0; } break;
    }
}

// Linux has one file for all event counters, timers and so on of the whole system, so locks on those can meet others.
static int has_own_file(i64 a) { u32 about[36] = {0}; return C(5, a, about) != 0 || about[6] >> 12 != 0; }

// Locks on files and parts of them, and files in memory. Each number that `open` gives can lock against the others.
// Nobody writes behind the end of a file, into the rest of its last page: what becomes of that isn't defined.
static struct { u8 *at; u64 pages, real, whole; i64 writes; } views[6];
static void locks(void) {
    i64 a, r; u64 k, n, i = below(6), from, count; u8 *at = views[i].at; struct { u16 kind, whence; u32 gap; i64 start, size; int who, gap2; } lock = {0};
    switch (below(12)) {
    case 0: case 1: say("open"); k = below(3); { const char *file = names[below(2)]; one("file", file[0]); one("rights", k); answer(C(2, file, k | 0100, 0644)); } break;
    case 2: say("write"); a = fd(); n = size() % 30000; from = below(6) << 12; one("from", from); answer(C(18, a, fill(n), n, from)); break;
    case 3: say("flock"); a = fd(); if (!has_own_file(a)) break; { static const u8 all[] = {5, 6, 5, 6, 8, 1, 7, 12}; k = all[below(8)]; if (k == 1) k = 8; one("how", k); answer(C(73, a, k)); } break;
    case 4: case 5: case 6: say("lock"); a = fd(); if (!has_own_file(a)) break; { static const u8 commands[] = {37, 37, 37, 36, 36, 6, 6, 5}; k = commands[below(8)]; one("command", k);
        lock.kind = below(12) ? below(3) : 3; lock.whence = below(9) ? 0 : below(4); lock.start = (i64)below(50) - 2; lock.size = (i64)below(40) - 5; lock.who = below(20) ? 0 : 1;
        one("kind", lock.kind); one("whence", lock.whence); one("start", lock.start); one("size", lock.size); one("who", lock.who);
        answer(r = C(72, a, k, &lock)); if (!r && (k == 5 || k == 36)) { one("kind", lock.kind); one("whence", lock.whence); one("start", lock.start); one("size", lock.size); one("who", lock.who == -1 ? -1 : lock.who > 1); } } break;
    case 7: case 8: if (at) { say("view"); one("which", i); one("write", views[i].writes); if (views[i].writes && views[i].whole) { n = below(views[i].whole); at[n << 12] = next(); at[(n << 12) + 4095] = next(); } break; }
        say("map"); a = fd(); { u32 about[36] = {0}; C(5, a, about); if (about[6] >> 12 == 12) break; } // TCP has a mapping of its own
        n = 1 + below(8); k = below(5) ? 3 : 1; u64 kind = 1 + below(2), offset = below(3) << 12; one("pages", n); one("rights", k); one("kind", kind); one("offset", offset); u64 about[18] = {0};
        C(5, a, about); r = C(9, 0, n << 12, k, kind, a, offset); if (r < 0) { answer(r); break; }
        views[i].real = about[6] > offset ? (about[6] - offset + 4095) >> 12 : 0; if (views[i].real > n) views[i].real = n; one("real", views[i].real);
        views[i].whole = about[6] > offset ? (about[6] - offset) >> 12 : 0; if (views[i].whole > n) views[i].whole = n;
        if (!views[i].real) { answer(C(11, r, n << 12)); break; } views[i].at = (u8 *)r; views[i].pages = n; views[i].writes = k == 3 && kind == 1; say(" mapped"); break;
    case 9: if (!at) break; say("look"); one("which", i); one("data", hash(at, views[i].real << 12)); break;
    case 10: if (!at) break; say("save"); one("which", i); answer(C(26, at, views[i].pages << 12, 4)); break;
    case 11: if (at) { say("unmap"); one("which", i); answer(C(11, at, views[i].pages << 12)); views[i].at = 0; } else { say("read"); a = fd(); n = size(); one("from", from = below(6) << 12); got(C(17, a, more, n, from)); } break;
    }
}

// What a socket can still do after a connection failed isn't specified, and programs close it then. So does this,
// with every other number of the same socket. A flag that all of them share shows which those are.
static void abandon(i64 a) {
    i64 before[40];
    for (int i = 3; i < 40; i++) before[i] = C(72, i, 3);
    C(72, a, 4, before[a] ^ 02000);
    for (int i = 3; i < 40; i++) if (before[i] >= 0 && C(72, i, 3) != before[i]) C(3, i);
    say(" given up");
}

static void sockets(void) {
    i64 a, r; u64 k, n; struct { u16 family, port; u32 ip; u64 zero; } to = {2, 0, 0x0100007f, 0}; int length = 16, value = 0, size4 = 4; static u16 ports[4]; static int owners[4];
    switch (below(20)) {
    case 0: case 1: say("socket"); k = 1 + below(2); one("kind", k); answer(C(41, 2, k | 04000, 0)); break;
    case 2: case 3: say("bind"); a = fd(); r = C(49, a, &to, 16); answer(r); if (!r && !C(51, a, &to, &length)) { one("has port", to.port != 0); k = below(4); ports[k] = to.port; owners[k] = a; } break;
    case 4: say("listen"); a = fd(); to.port = 1; length = 16; r = C(51, a, &to, &length); answer(r == 0 && to.family == 2 && to.port == 0 ? 0 : C(50, a, 5)); break;
    case 5: case 6: case 7: say("connect"); a = fd(); k = below(4); to.port = ports[k]; if (!to.port) break; one("to", owners[k]); r = C(42, a, &to, 16); answer(r); { int entry[2] = {(int)a, 4}; if (r == -115) { C(7, entry, 1, 200); C(55, a, 1, 4, &value, &size4); one("then", value); } if (value || r == -103 || r == -104 || r == -111) abandon(a); } break;
    case 8: case 9: say("accept"); a = fd(); { int entry[2] = {(int)a, 1}; C(7, entry, 1, 1); } answer(C(288, a, 0, 0, 04000)); break;
    case 10: case 11: say("send"); a = fd(); n = below(3000); one("size", n); answer(C(44, a, fill(n), n, 0x4000, 0, 0)); { struct { u64 s, n; } t = {0, 3000000}; C(35, &t); } break;
    case 12: case 13: say("receive"); a = fd(); n = size(); k = below(2) * 2; one("flags", k); got(C(45, a, more, n, k, 0, 0)); break;
    case 14: say("shutdown"); a = fd(); k = below(4); one("how", k); if (C(52, a, &to, &length)) break; answer(C(48, a, k)); { struct { u64 s, n; } t = {0, 3000000}; C(35, &t); } break;
    case 15: say("error"); a = fd(); answer(C(55, a, 1, 4, &value, &size4)); one("is", value); break;
    case 16: say("option"); a = fd(); { static const u8 all[][2] = {{1, 3}, {1, 9}, {1, 2}, {1, 30}, {6, 1}, {1, 6}, {1, 15}}; k = below(7); one("which", k); value = 0; r = C(55, a, all[k][0], all[k][1], &value, &size4); answer(r); one("is", value); if (below(2) && k != 0 && k != 3) { value = 1; one("set", C(54, a, all[k][0], all[k][1], &value, 4)); } } break;
    case 17: say("peer"); a = fd(); answer(C(52, a, &to, &length)); one("length", length); break;
    case 18: say("unread"); a = fd(); answer(C(16, a, 0x541b, &value)); one("count", value); break;
    case 19: say("poll"); { int list[8]; for (int i = 0; i < 4; i++) { list[2 * i] = fd(); list[2 * i + 1] = 0x2005; } answer(C(7, list, 4, 0)); for (int i = 0; i < 4; i++) { put(' '); octal((u32)list[2 * i + 1] >> 16); } } break;
    }
}

static void signals(void) {
    static const u8 some[] = {1, 2, 10, 12, 15}; u64 set = 0, old = 0, k; i64 a, r; u32 info[32]; struct { u64 s, n; } none = {0, 0};
    for (int i = below(4); i; i--) set |= 1ul << (some[below(5)] - 1);
    switch (below(7)) {
    case 0: case 1: k = some[below(5)]; say("send"); one("signal", k); a = C(186); answer(C(200, a, k)); break;
    case 2: say("pending"); answer(C(127, &old, 8)); put(' '); octal(old); break;
    case 3: say("wait"); octal(set); memset(info, 0, sizeof info); r = C(128, &set, info, &none, 8); answer(r); one("info", r > 0 ? info[0] : 0); break;
    case 4: say("signalfd"); octal(set); answer(C(289, -1, &set, 8, 04000)); break;
    case 5: say("read"); a = fd(); r = C(0, a, info, 128); answer(r); if (r == 128) one("signal", info[0]); break;
    case 6: say("ignore"); k = some[below(5)]; { u64 action[4] = {below(2), 0x04000000, 0, 0}, before[4] = {7, 7, 7, 7}; one("signal", k); one("to", action[0]); answer(C(13, k, action, before, 8)); one("was", before[0]); } break;
    }
}

static i64 parse(const char *s) { i64 n = 0; while (*s) n = n * 10 + *s++ - '0'; return n; }

__attribute__((used)) static void begin(i64 *stack) {
    const char **args = (const char **)(stack + 1);
    u64 steps = parse(args[2]), all = ~0ul; const char *groups = stack[0] > 3 ? args[3] : "fp"; u64 count = 0;
    state = parse(args[1]) * 0x9e3779b97f4a7c15ul + 1; for (int i = 0; i < 10; i++) next();
    memset(lengthy, 'n', 299); while (groups[count]) count++;
    C(14, 0, &all, 0, 8);
    C(436, 3, 0x7fffffff, 0);
    for (u64 i = 0; i < steps; i++) {
        number(i); put(' ');
        char group = groups[below(count)];
        if (group != 'm' && below(3) == 0) numbers();
        else if (group == 'f') files(); else if (group == 'p') pipes(); else if (group == 'm') memory(); else if (group == 's') sockets(); else if (group == 'l') locks(); else signals();
        put('\n');
    }
    for (u64 at = 0; at < used;) { i64 r = C(1, 1, text + at, used - at); if (r <= 0) break; at += r; }
    C(231, 0);
}

__asm__(".globl _start\n_start: xor %ebp, %ebp\nmov %rsp, %rdi\nand $-16, %rsp\ncall begin\n");
