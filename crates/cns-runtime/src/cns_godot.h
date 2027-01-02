/* What the C of a program for Godot uses besides `cns.h`. `cns_godot.c` has the rest.

   Godot loads the program as a library, and calls `cns_godot` in it. That says which scripts there are. Each node with one of
   them has a `cns_script` with its fields here. All that Godot calls goes through `cns_guards`, so an error ends only that call.

   All of this is in one thread. */

#ifndef CNS_GODOT_H
#define CNS_GODOT_H

#include "cns.h"

/* What the program asks Godot for. */

/* What a String is there. Each of them is only a pointer, and 0 is an empty one. */
typedef enum { CNS_STRING, CNS_NAME, CNS_PATH } cns_text_type;

/* A text that is in the source. Godot has it from its first use until the end. */
typedef struct cns_known {
    const char *text;
    /* In bytes. */
    int64_t size;
    cns_text_type type;
    bool is_made;
    void *made;
    struct cns_known *next;
} cns_known;

/* A function of a class. It is looked for when somebody calls it for the first time. */
typedef struct {
    const char *class, *name;
    int64_t hash;
    const void *found;
} cns_asked;

/* The only object of a class. */
typedef struct {
    const char *class;
    void *found;
} cns_single;

/* These are in Godot. The first one calls a function of it, with pointers to all values. The others give the object with a
   number, or 0 if it is gone, and the number of an object. */
extern void (*cns_call_godot)(const void *function, void *object, const void *const *values, void *result);
extern void *(*cns_object_with)(uint64_t id);
extern uint64_t (*cns_number_of)(const void *object);

void cns_make_known(cns_known *text);
void cns_find_function(cns_asked *function);
void cns_find_single(cns_single *single);
/* Stops the calls, as an object is not there any more, or Godot does not have something. */
_Noreturn void cns_gone(const char *class);
_Noreturn void cns_not_in_godot(const char *class, const char *name);
/* Godot could not call a function, and this says why. */
_Noreturn void cns_not_called(const char *class, const char *name, const char *why);

static inline const void *cns_known_text(cns_known *text) {
    if (cns_rare(!text->is_made)) cns_make_known(text);
    return &text->made;
}

static inline const void *cns_found(cns_asked *function) {
    if (cns_rare(!function->found)) cns_find_function(function);
    return function->found;
}

static inline void *cns_single_object(cns_single *single) {
    if (cns_rare(!single->found)) cns_find_single(single);
    return single->found;
}

/* An object by the number that the program has. */
static inline void *cns_object(int64_t id, const char *class) {
    void *object = cns_object_with((uint64_t)id);
    if (cns_rare(!object)) cns_gone(class);
    return object;
}

/* The same for one that Godot counts. As long as the program has it, it is there. */
static inline void *cns_counted(const cns_link *link, const char *class) {
    if (cns_rare(!link->is_open)) cns_gone(class);
    return (void *)link->id;
}

/* The same for an object that can be anything, see `cns_any`. */
void *cns_any_object(const cns_link *link);
/* Gives 0 if it is gone. */
void *cns_look(const cns_link *link);

/* The number of an object, or 0 if there is none. No object has that. */
static inline int64_t cns_number(const void *object) {
    return object ? (int64_t)cns_number_of(object) : 0;
}

/* A String for Godot. Whoever gets it has to let go of it. */
void *cns_give_text(const cns_text *text, cns_text_type type);
void cns_let_go_of(void **text, cns_text_type type);
/* A copy of one from there. */
cns_text *cns_copy_text(const void *text, cns_text_type type);
/* The same, and lets go of it. */
cns_text *cns_take_text(void **text, cns_text_type type);

/* For a variable with an object that Godot counts: this one does not use it any more when the variable is no longer there. */
#define CNS_HELD_OBJECT __attribute__((cleanup(cns_let_go_object)))
void cns_let_go_object(void **object);
/* Gives the program what is in such a variable, which has nothing afterwards. */
void *cns_keep_object(const cns_kind *kind, void **object);
/* The same for an object that somebody else still has. */
void *cns_share_object(const cns_kind *kind, void *object);
/* Puts an object of the program where Godot wants to have it, and counts that. */
void cns_give_object(void *to, const cns_link *link);

/* An object that can be anything. The `id` of its link says what it is: where it is if Godot counts it, which has no bit at the
   end, twice its number and 1 if Godot does not, or where a value is that the program only keeps, and 2. */
void *cns_any(const cns_kind *kind, void *object);
/* One that Godot does not count, by its number. */
void *cns_hold(const cns_kind *kind, int64_t id);

/* Values that Godot has in a form of its own. */

/* What one of them is there, and how the program has it. The C for a program has a table of these. */
typedef struct cns_form {
    enum {
        CNS_AS_WHOLE,
        CNS_AS_FLOAT,
        CNS_AS_BOOL,
        CNS_AS_TEXT,
        /* Such as a vector or a colour. */
        CNS_AS_GROUP,
        /* The program has the number of this one. */
        CNS_AS_OBJECT,
        /* And Godot counts this one. */
        CNS_AS_COUNTED,
        /* This can be both. */
        CNS_AS_ANY_OBJECT,
        /* The program only keeps it, as for a Callable. */
        CNS_AS_KEPT,
        CNS_AS_BYTES,
        CNS_AS_LIST,
        CNS_AS_DICTIONARY,
        /* It says itself which type it has. */
        CNS_AS_ANYTHING
    } what;
    /* Its number in `Variant.Type`, or CNS_ANYTHING. */
    int type;
    /* How many bytes it has in the program. */
    size_t size;
    /* Of a group, see `Group` in `cns-godot`. */
    uint8_t count;
    bool is_whole, is_turned;
    /* Of an object. */
    const char *class;
    /* Of what the program counts. */
    const cns_kind *kind;
    /* What each element of a list is. In a Dictionary, this is for the key and for the value, which starts after so many bytes. */
    const struct cns_form *item;
    size_t second;
    /* For a value that can be anything: what it is with each type, and after how many bytes that starts. */
    const struct cns_variant *variants;
    /* The program has this if there is nothing in it. */
    const void *empty;
} cns_form;

typedef struct cns_variant {
    const cns_form *form;
    size_t at;
} cns_variant;

enum { CNS_ANYTHING = 64 };

/* A value of Godot with its type, or none if that is 0. */
typedef struct {
    int type;
    /* The largest one is a Projection. */
    _Alignas(16) char bytes[64];
} cns_value;

/* For a variable with one. */
#define CNS_HELD_VALUE __attribute__((cleanup(cns_let_go_value)))
void cns_let_go_value(cns_value *value);
/* An empty one of this type. */
void cns_start_value(cns_value *value, int type);
/* Makes a value for Godot out of what the program has in `from`. There is nothing in `to` before. */
void cns_give(const cns_form *form, const void *from, cns_value *to);
/* The same for the result of a function that Godot has called. */
void cns_give_result(const cns_form *form, const void *from, void *result);
/* Gives the program a copy of a value of Godot. What is in `to` is not freed. After an error, nothing in it is for anybody. */
void cns_take(const cns_form *form, const void *from, void *to);

/* A function of an object that somebody else can call. */
void *cns_callable(const cns_kind *kind, void *object, cns_known *name);

/* Calls a function that takes any number of values. The first ones have these types, and the others are in an Array. */
typedef struct {
    int type;
    const void *value;
} cns_typed;
void cns_call_open(cns_asked *function, void *object, const cns_typed *given, int64_t count, const cns_value *others, int type, void *result);

/* A new object of a class. */
void *cns_make_object(cns_known *class);
bool cns_is_a(void *object, cns_known *class);

/* Scripts. */

/* What each of them has in front of its fields. */
typedef struct cns_script {
    const struct cns_script_kind *kind;
    /* The number of its node. */
    int64_t node;
    /* Whether the fields are here. A function that can change them has them until it is over, and an error frees them there. */
    bool has_fields;
    /* After an error, nobody calls it any more. */
    bool has_failed;
    /* Whether it has said that somebody calls it in a wrong way. */
    bool has_complained;
    /* Whether the node is gone. */
    bool goes;
    /* How many of its functions are active. */
    int active;
    /* The calls that wait until there is none. */
    struct cns_waiting *first, *last;
    /* The next one whose node went away in another thread, see `gone_elsewhere`. */
    struct cns_script *next_gone;
} cns_script;

/* A parameter or the result of a function that others can call. */
typedef struct {
    int type;
    /* Of an object. Without `is_needed`, there can be none. */
    const char *class;
    bool is_needed, is_counted;
} cns_from_others;

/* A function of a script that Godot calls. */
typedef struct {
    /* What Godot calls it, and what the program does. */
    const char *name, *function;
    /* Where it is written. */
    const char *source;
    uint32_t line;
    /* Whether Godot needs what it gives, so that it cannot wait. */
    bool gives;
    /* How many bytes its arguments need. The functions after that make them out of what Godot has, and free what is left
       of them. They are missing if there is nothing to do. */
    size_t size;
    void (*take)(void *args, const void *const *given);
    void (*drop)(void *args);
    /* Calls it, and takes what is in the arguments. */
    void (*run)(cns_script *script, void *args, void *result);
    /* If others can call it. */
    const cns_from_others *types;
    size_t type_count;
    cns_from_others result;
} cns_called;

/* A field that one can change in the editor. */
typedef struct {
    const char *name;
    enum {
        CNS_FIELD_WHOLE,
        CNS_FIELD_FLOAT,
        CNS_FIELD_FLOAT32,
        CNS_FIELD_BOOL,
        CNS_FIELD_TEXT,
        /* Such as a vector or a colour. */
        CNS_FIELD_GROUP,
        CNS_FIELD_CHOICE,
        /* Of these, several can be together. */
        CNS_FIELD_SET
    } form;
    /* How many bytes after the start of the script it is. */
    size_t at;
    /* The limits of a whole number. */
    int64_t low, high;
    /* The names that one can choose, with a `,` between them. If they do not count from 0, each has a `:` and its number. */
    const char *names;
    /* Numbers that belong together, see `Group` in `cns-godot`. */
    struct {
        uint8_t type, count;
        bool is_whole, is_turned;
    } group;
} cns_in_editor;

typedef struct cns_script_kind {
    /* What it is called, and the class that it belongs to. */
    const char *name, *class;
    /* Where it is declared. */
    const char *source;
    uint32_t line;
    size_t size;
    /* `make` calls `new`. */
    void (*make)(cns_script *script), (*drop)(cns_script *script);
    const cns_called *calls;
    size_t call_count;
    const cns_in_editor *fields;
    size_t field_count;
    /* What others can call by its name. */
    const cns_called *shared;
    size_t shared_count;
} cns_script_kind;

/* These are in `cns_start.c`. */
extern const cns_script_kind cns_scripts[];
extern const size_t cns_script_count;
/* How many bytes the program may use. */
extern const size_t cns_memory;

/* These are in `guest.rs`. The program begins in the thread from which all calls come, and whose stack can grow down to `end`.
   `show` gets errors, `say` what the program prints, and `leave` ends everything after an error that no call can end. */
void cns_begin_as_guest(char *end, void (*show)(const char *why, const char *calls, const char *function, const char *source, uint32_t line),
                        void (*say)(const char *text, size_t size), void (*leave)(int code));
/* Calls a function of the program. Gives whether an error has ended it. */
bool cns_guards(void (*run)(void *), void *with);
/* A String out of these bytes. What is not UTF-8 becomes another character. */
cns_text *cns_text_of_host(const char *bytes, size_t size);

#endif
