// Starts other programs for lib.rt, which can't do that itself. Each thread has its own command and output.

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

typedef struct { char *bytes; size_t size, room; } Text;

static _Thread_local Text words, output;

static int make_room(Text *text, size_t more) {
    if (text->room - text->size >= more) return 1;
    size_t room = (text->room + more) * 2;
    char *bytes = realloc(text->bytes, room);
    if (bytes) text->bytes = bytes, text->room = room;
    return bytes != 0;
}

// The program's name and its arguments, with a 0 after each.
void command_add(uint8_t byte) { if (make_room(&words, 1)) words.bytes[words.size++] = byte; }

// Runs it, and waits for its end. The result is its status, 128 and the signal that ended it, or an error below 0.
int32_t command_run(uint8_t keeps_output) {
    extern char **environ;
    size_t count = 0;
    for (size_t i = 0; i < words.size; i++) count += words.bytes[i] == 0;
    char **list = calloc(count + 1, sizeof *list);
    if (!list || !count) return free(list), words.size = 0, -EINVAL;
    for (size_t i = 0, n = 0; n < count; n++) { list[n] = words.bytes + i; while (words.bytes[i++]); }

    int pipes[2] = {-1, -1}, status = 0;
    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions), output.size = 0;
    if (keeps_output && !pipe2(pipes, O_CLOEXEC)) posix_spawn_file_actions_adddup2(&actions, pipes[1], 1);
    pid_t child;
    int error = posix_spawnp(&child, list[0], &actions, 0, list, environ);
    posix_spawn_file_actions_destroy(&actions), free(list), words.size = 0;
    if (pipes[1] >= 0) close(pipes[1]);
    while (!error && pipes[0] >= 0 && make_room(&output, 1 << 16)) {
        ssize_t size = read(pipes[0], output.bytes + output.size, output.room - output.size);
        if (size > 0) output.size += size; else if (size == 0 || errno != EINTR) break;
    }
    if (pipes[0] >= 0) close(pipes[0]);
    if (error) return -error;
    while (waitpid(child, &status, 0) < 0) if (errno != EINTR) return -errno;
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
}

// What it printed, byte by byte, and -1 after the end.
int32_t command_output(uint64_t at) { return at < output.size ? (uint8_t)output.bytes[at] : -1; }
