#include <dlfcn.h>
#include <stdbool.h>

/* Takes the place of a Godot that has nothing of what the library asks for. */
static void *none(const char *name) {
    (void)name;
    return 0;
}

const char *load(const char *path) {
    void *library = dlopen(path, RTLD_NOW);
    if (!library) return dlerror();
    bool (*begin)(void *(*get)(const char *name), void *library, void *start);
    *(void **)&begin = dlsym(library, "cns_godot");
    if (!begin) return dlerror();
    if (dlsym(library, "cns_text_of_host")) return "what only belongs to the library can be seen from outside";
    void *start[4];
    return begin(none, library, start) ? "it begins without Godot" : "it was loaded, and looks for Godot";
}
