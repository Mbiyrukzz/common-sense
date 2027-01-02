/* What an app for Windows has around its program. Windows opens no console for it. So if nobody would see why the program has ended
   with an error, a small window says it.

   `cns` writes CNS_APP before this, which is the title of the app, and calls the `main` of the program `cns_main_of_app`. */

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int cns_main_of_app(int count, char **args);

/* The window shows this many bytes at most, and this many lines. These are the last ones. With more, its button could be below the
   screen. */
enum { CNS_TEXT = 2000, CNS_LINES = 30 };
static const wchar_t cns_start_of_text[] = L"This app has ended because of an error.\n\n";

static struct {
    /* Who reads what the program writes to stderr, and where. There is nobody if somebody else sees it. */
    HANDLE reader, from;
    /* The other end, as C knows it. */
    int to;
    char text[CNS_TEXT];
    size_t size;
    bool is_cut;
    /* The program has ended by itself, and not with an error. */
    bool is_fine;
} cns_window;

static DWORD WINAPI cns_read_errors(void *nothing) {
    (void)nothing;
    char part[256];
    DWORD got;
    while (ReadFile(cns_window.from, part, sizeof part, &got, 0) && got) {
        size_t all = cns_window.size + got;
        if (all > CNS_TEXT) {
            size_t gone = all - CNS_TEXT;
            cns_window.size -= gone;
            memmove(cns_window.text, cns_window.text + gone, cns_window.size);
            cns_window.is_cut = true;
        }
        memcpy(cns_window.text + cns_window.size, part, got);
        cns_window.size += got;
    }
    return 0;
}

static void cns_show_errors(void) {
    const char *text = cns_window.text, *end = text + cns_window.size;
    while (end > text && strchr("\r\n ", end[-1])) end--;
    if (cns_window.is_cut) {
        /* The first line can be half of one. If it is the only one, it stays, but not half of a character. */
        const char *line = memchr(text, '\n', (size_t)(end - text));
        if (line) text = line + 1;
        while (text < end && (*text & 0xc0) == 0x80) text++;
    }
    int lines = 0;
    for (const char *at = end; at > text; at--)
        if (at[-1] == '\n' && ++lines == CNS_LINES) text = at;
    if (text == end) return;
    enum { START = sizeof cns_start_of_text / sizeof *cns_start_of_text - 1 };
    static wchar_t shown[START + CNS_TEXT + 1];
    memcpy(shown, cns_start_of_text, sizeof cns_start_of_text);
    shown[START + MultiByteToWideChar(CP_UTF8, 0, text, (int)(end - text), shown + START, CNS_TEXT)] = 0;
    /* The window of a game is still there, and may cover all of the screen. */
    MessageBoxW(0, shown, CNS_APP, MB_OK | MB_ICONERROR | MB_TASKMODAL | MB_TOPMOST | MB_SETFOREGROUND);
}

/* The program ends. This is also called if an error has ended it, or C in it did. */
static void cns_end_app(void) {
    if (cns_window.is_fine) return;
    /* These were all who could write there, so whoever reads sees the end. */
    SetStdHandle(STD_ERROR_HANDLE, 0);
    freopen("NUL", "w", stderr);
    _close(cns_window.to);
    WaitForSingleObject(cns_window.reader, INFINITE);
    cns_show_errors();
}

/* Whether what the program writes there goes somewhere, for example into a file. */
static bool cns_is_open(HANDLE output) {
    return output && output != INVALID_HANDLE_VALUE && GetFileType(output) != FILE_TYPE_UNKNOWN;
}

/* From now on, what goes to one of these goes there. Gives the number that C has for it. */
static int cns_lead(DWORD which, FILE *stream, HANDLE to) {
    SetStdHandle(which, to);
    int number = _open_osfhandle((intptr_t)to, _O_TEXT);
    if (number >= 0 && freopen("NUL", "w", stream)) {
        _dup2(number, _fileno(stream));
        if (stream == stderr) setvbuf(stream, 0, _IONBF, 0);
    }
    return number;
}

static void cns_open_outputs(void) {
    struct {
        DWORD which;
        FILE *stream;
        HANDLE to;
    } outputs[] = {{STD_OUTPUT_HANDLE, stdout}, {STD_ERROR_HANDLE, stderr}};
    bool is_open[2];
    for (int i = 0; i < 2; i++) {
        outputs[i].to = GetStdHandle(outputs[i].which);
        is_open[i] = cns_is_open(outputs[i].to);
    }
    /* Somebody may have started it in a terminal. This changes the two, and so what is open has to be put back. */
    bool has_console = AttachConsole(ATTACH_PARENT_PROCESS);
    for (int i = 0; i < 2; i++) {
        DWORD which = outputs[i].which;
        if (is_open[i]) {
            SetStdHandle(which, outputs[i].to);
        } else if (has_console) {
            DWORD others = FILE_SHARE_READ | FILE_SHARE_WRITE;
            HANDLE console = CreateFileW(L"CONOUT$", GENERIC_READ | GENERIC_WRITE, others, 0, OPEN_EXISTING, 0, 0);
            if (console != INVALID_HANDLE_VALUE) cns_lead(which, outputs[i].stream, console);
        } else if (which == STD_ERROR_HANDLE) {
            HANDLE to;
            if (!CreatePipe(&cns_window.from, &to, 0, 0)) continue;
            cns_window.reader = CreateThread(0, 0, cns_read_errors, 0, 0, 0);
            if (!cns_window.reader) continue;
            cns_window.to = cns_lead(which, stderr, to);
            if (cns_window.to < 0) continue;
            /* If the app starts another program that stays longer, that must not be able to write there too. */
            SetHandleInformation((HANDLE)_get_osfhandle(_fileno(stderr)), HANDLE_FLAG_INHERIT, 0);
            atexit(cns_end_app);
        }
    }
}

int main(int count, char **args) {
    cns_open_outputs();
    int code = cns_main_of_app(count, args);
    cns_window.is_fine = !code;
    return code;
}
