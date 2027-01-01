#include <stdbool.h>
#ifdef _WIN32
#include <stdio.h>
#include <windows.h>

static void *load_library(const char *path) { return LoadLibraryA(path); }

static void *find(void *library, const char *name) { return (void *)GetProcAddress(library, name); }

static const char *what_is_wrong(void) {
    static char text[40];
    snprintf(text, sizeof text, "Windows has error %lu", GetLastError());
    return text;
}
#else
#include <dlfcn.h>

static void *load_library(const char *path) { return dlopen(path, RTLD_NOW); }

static void *find(void *library, const char *name) { return dlsym(library, name); }

static const char *what_is_wrong(void) { return dlerror(); }
#endif

/* Takes the place of a Godot that has nothing of what the library asks for. */
static void *none(const char *name) {
    (void)name;
    return 0;
}

const char *load(const char *path) {
    void *library = load_library(path);
    if (!library) return what_is_wrong();
    bool (*begin)(void *(*get)(const char *name), void *library, void *start);
    *(void **)&begin = find(library, "cns_godot");
    if (!begin) return what_is_wrong();
    if (find(library, "cns_text_of_host")) return "what only belongs to the library can be seen from outside";
    void *start[4];
    return begin(none, library, start) ? "it begins without Godot" : "it was loaded, and looks for Godot";
}
