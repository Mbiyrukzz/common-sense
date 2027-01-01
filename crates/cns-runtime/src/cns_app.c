/* What an app on Android has around its program. Android starts a part of SDL that is in Java. That calls `SDL_main`, in a thread of its
   own. Nobody sees a terminal there, so what the program prints goes into the log of the phone, which `adb logcat` shows.

   `cns` writes CNS_APP before this, which is what the app is called in the log. */

#include <android/log.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* That of the program. */
int main(int count, char **args);

/* These are in SDL. They give 0 if something went wrong. */
const char *SDL_GetAndroidInternalStoragePath(void);
const char *SDL_GetAndroidCachePath(void);

/* The log has a limit for one line. */
enum { CNS_LINE = 4000 };

typedef struct {
    /* What others know it by, and how important it is in the log. */
    int number, level;
    /* Where the other end is, and who reads there. */
    int from;
    pthread_t reader;
    bool is_read;
} cns_output;

static cns_output cns_outputs[] = {{1, ANDROID_LOG_INFO}, {2, ANDROID_LOG_ERROR}};
enum { CNS_OUTPUTS = sizeof cns_outputs / sizeof *cns_outputs };

/* Writes this many bytes into the log, and moves the rest to the start. The one after these gets lost if `drops` is true. */
static void cns_log(const cns_output *output, char *line, size_t *size, size_t count, bool drops) {
    char next = line[count];
    line[count] = 0;
    __android_log_write(output->level, CNS_APP, line);
    line[count] = next;
    size_t gone = count + drops;
    *size -= gone;
    memmove(line, line + gone, *size);
}

static void *cns_read_output(void *at) {
    const cns_output *output = at;
    char line[CNS_LINE + 1];
    size_t size = 0;
    while (true) {
        ssize_t got = read(output->from, line + size, CNS_LINE - size);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) break;
        size += (size_t)got;
        const char *end;
        while ((end = memchr(line, '\n', size))) cns_log(output, line, &size, (size_t)(end - line), true);
        if (size < CNS_LINE) continue;
        /* A longer one becomes two, but not in the middle of a character. */
        size_t count = size;
        while (count > size - 3 && (line[count - 1] & 0xc0) == 0x80) count--;
        if ((line[count - 1] & 0xc0) == 0xc0) count--;
        else count = size;
        cns_log(output, line, &size, count, false);
    }
    if (size) cns_log(output, line, &size, size, false);
    return 0;
}

static void cns_open_output(cns_output *output) {
    int ends[2];
    if (pipe2(ends, O_CLOEXEC)) return;
    output->from = ends[0];
    output->is_read = !pthread_create(&output->reader, 0, cns_read_output, output);
    if (output->is_read) dup2(ends[1], output->number);
    close(ends[1]);
}

/* Waits until all of it is in the log. */
static void cns_close_outputs(void) {
    fflush(0);
    int nowhere = open("/dev/null", O_WRONLY | O_CLOEXEC);
    for (int i = 0; i < CNS_OUTPUTS; i++) {
        /* That was the only one who could write there, so whoever reads sees the end. */
        if (nowhere >= 0) dup2(nowhere, cns_outputs[i].number);
        else close(cns_outputs[i].number);
        if (cns_outputs[i].is_read) pthread_join(cns_outputs[i].reader, 0);
        cns_outputs[i].is_read = false;
    }
}

/* An error has ended the program, or C in it did. Java still runs, so nothing of what it uses may be cleaned up. */
static void cns_end_app(void) {
    cns_close_outputs();
    _exit(3);
}

__attribute__((visibility("default"))) int SDL_main(int count, char **args) {
    (void)count;
    (void)args;
    for (int i = 0; i < CNS_OUTPUTS; i++) cns_open_output(&cns_outputs[i]);
    setvbuf(stdout, 0, _IOLBF, BUFSIZ);
    atexit(cns_end_app);
    /* Only the app itself can use this folder. */
    const char *folder = SDL_GetAndroidInternalStoragePath();
    if (!folder || chdir(folder)) __android_log_write(ANDROID_LOG_WARN, CNS_APP, "there is no folder for files");
    const char *temporary = SDL_GetAndroidCachePath();
    if (temporary) setenv("TMPDIR", temporary, 1);
    int code = main(0, 0);
    cns_close_outputs();
    /* Android would keep this process, and SDL would find itself in it if somebody starts the app again. */
    _exit(code);
}
