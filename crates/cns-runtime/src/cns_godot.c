/* What stands between Godot and the program, see `cns_godot.h`. It is the same for each program for Godot.

   Godot's interface is a list of functions in C, which one asks for by their names. What is used of that is declared here, as
   `gdextension_interface.h` of Godot has it, but with shorter names. */

/* For the stack of a thread. */
#define _GNU_SOURCE
#include "cns_godot.h"

#include <unistd.h>
#ifdef _WIN32
/* The header that has this also has types with the names from below. */
__declspec(dllimport) void GetCurrentThreadStackLimits(uintptr_t *end, uintptr_t *start);
/* Without this, others could call everything that is in the library. */
#define SHOWN __declspec(dllexport)
#else
#include <pthread.h>
#define SHOWN __attribute__((visibility("default")))
#endif

/* The types of Godot that are used here, by their numbers. */
enum { BOOL = 1, INT = 2, FLOAT = 3, STRING = 4, STRING_NAME = 21, NODE_PATH = 22 };

/* A value of any type. */
typedef struct {
    _Alignas(8) char bytes[40];
} variant;

typedef struct {
    int type;
    const void *name, *class;
    uint32_t hint;
    const void *hint_text;
    uint32_t usage;
} property;

typedef struct {
    const void *name;
    void *data;
    void (*call)(void *data, void *script, const void *const *values, int64_t count, void *result, void *error);
    void (*call_directly)(void *data, void *script, const void *const *values, void *result);
    uint32_t flags;
    uint8_t gives;
    property *result;
    int result_form;
    uint32_t count;
    property *values;
    int *forms;
    uint32_t usual_count;
    void **usual;
} method;

typedef struct {
    uint8_t is_virtual, is_abstract, is_exposed, is_runtime;
    const void *icon;
    /* What these scripts do without: fields that are not known before, and being told about everything. */
    void *others[11];
    void *(*create)(void *kind, uint8_t notifies);
    void (*forget)(void *kind, void *script);
    void *(*create_again)(void *kind, void *object);
    void *find_directly;
    void *(*find)(void *kind, const void *name, uint32_t hash);
    void (*call)(void *script, const void *name, void *called, const void *const *given, void *result);
    void *kind;
} class_info;

enum { SCENE_LEVEL = 2 };

typedef struct {
    int first_level;
    void *data;
    void (*open)(void *data, int level);
    void (*close)(void *data, int level);
} start;

/* The type, the name and the parameters of each function. */
#define NEEDS(X)                                                                                                               \
    X(void *, classdb_construct_object3, (const void *class))                                                                  \
    X(const void *, classdb_get_method_bind, (const void *class, const void *name, int64_t hash))                              \
    X(void, classdb_register_extension_class6, (void *library, const void *name, const void *parent, const class_info *info))   \
    X(void, classdb_register_extension_class_method, (void *library, const void *class, const method *info))                   \
    X(void, classdb_register_extension_class_property,                                                                         \
      (void *library, const void *class, const property *info, const void *setter, const void *getter))                        \
    X(void, classdb_unregister_extension_class, (void *library, const void *class))                                            \
    X(void *, global_get_singleton, (const void *name))                                                                        \
    X(void (*)(void *, void *), get_variant_from_type_constructor, (int type))                                                 \
    X(void (*)(void *, void *), get_variant_to_type_constructor, (int type))                                                   \
    X(void, object_set_instance, (void *object, const void *class, void *script))                                              \
    X(void, print_script_error_with_message,                                                                                   \
      (const char *why, const char *text, const char *function, const char *source, int32_t line, uint8_t is_shown))           \
    X(void, ref_set_object, (void *reference, void *object))                                                                   \
    X(void, string_name_new_with_utf8_chars_and_len, (void *to, const char *text, int64_t size))                               \
    X(int64_t, string_new_with_utf8_chars_and_len2, (void *to, const char *text, int64_t size))                                \
    X(int64_t, string_to_utf8_chars, (const void *from, char *to, int64_t room))                                               \
    X(uint8_t, variant_can_convert_strict, (int from, int to))                                                                 \
    X(void, variant_destroy, (void *value))                                                                                    \
    X(void (*)(void *, const void *const *), variant_get_ptr_constructor, (int type, int32_t which))                            \
    X(void (*)(void *), variant_get_ptr_destructor, (int type))                                                                \
    X(void (*)(void *, const void *const *, int32_t), variant_get_ptr_utility_function, (const void *name, int64_t hash))      \
    X(int, variant_get_type, (const void *value))

#define DECLARE(type, name, params) static __typeof__(type)(*name) params;
NEEDS(DECLARE)

void (*cns_call_godot)(const void *function, void *object, const void *const *values, void *result);
void *(*cns_object_with)(uint64_t id);
uint64_t (*cns_number_of)(const void *object);

/* The library, as Godot calls it. */
static void *library;

/* What makes a text of one type out of one of another, and what lets go of one. */
static void (*from_text)(void *, const void *const *), (*from_name)(void *, const void *const *), (*from_path)(void *, const void *const *);
static void (*forgets[3])(void *);

/* All that have to go at the end. */
static cns_known *known_texts;

/* For errors that are not in the program, but in how somebody uses a script of it. */
static void complain(const char *why, const char *function, const char *source, uint32_t line) {
    print_script_error_with_message(why, why, function, source, (int32_t)line, true);
}

/* All scripts are in one thread, and nobody needs more than an error if Godot uses one from another. */
#define IS_ELSEWHERE ": all scripts are in the thread in which Godot has started, and this is another one"

/* Each script says this only once, as Godot calls some functions for each picture. It can be in any thread. */
static void not_called(cns_script *script, const cns_called *called, const char *why) {
    if (!__atomic_exchange_n(&script->has_complained, true, __ATOMIC_RELAXED)) complain(why, called->function, called->source, called->line);
}

/* Texts. */

static void *new_name(const char *text) {
    void *name = 0;
    string_name_new_with_utf8_chars_and_len(&name, text, (int64_t)strlen(text));
    return name;
}

static void *new_text(const char *text, int64_t size, cns_text_type type) {
    void *made = 0;
    if (type == CNS_NAME) {
        string_name_new_with_utf8_chars_and_len(&made, text, size);
        return made;
    }
    string_new_with_utf8_chars_and_len2(&made, text, size);
    if (type == CNS_STRING) return made;
    void *path = 0;
    from_text(&path, (const void *const[]){&made});
    forgets[CNS_STRING](&made);
    return path;
}

void cns_make_known(cns_known *text) {
    text->made = new_text(text->text, text->size, text->type);
    text->is_made = true;
    text->next = known_texts;
    known_texts = text;
}

void *cns_give_text(const cns_text *text, cns_text_type type) {
    return new_text(text->bytes, text->size, type);
}

void cns_let_go_of(void **text, cns_text_type type) {
    if (*text) forgets[type](text);
    *text = 0;
}

static void let_go_of_string(void **text) {
    cns_let_go_of(text, CNS_STRING);
}

static void free_bytes(char **bytes) {
    free(*bytes);
}

cns_text *cns_copy_text(const void *text, cns_text_type type) {
    /* An error can end this as soon as the program makes its String. */
    __attribute__((cleanup(let_go_of_string))) void *made = 0;
    if (type != CNS_STRING) {
        (type == CNS_NAME ? from_name : from_path)(&made, &text);
        text = &made;
    }
    char some[256];
    __attribute__((cleanup(free_bytes))) char *many = 0;
    char *bytes = some;
    int64_t size = string_to_utf8_chars(text, some, sizeof some);
    if (size > (int64_t)sizeof some) {
        bytes = many = malloc((size_t)size);
        if (!many) cns_no_memory_at_all();
        string_to_utf8_chars(text, many, size);
    }
    return cns_text_of_host(bytes, (size_t)size);
}

static void let_go_of_name(void **text) {
    cns_let_go_of(text, CNS_NAME);
}

static void let_go_of_path(void **text) {
    cns_let_go_of(text, CNS_PATH);
}

cns_text *cns_take_text(void **text, cns_text_type type) {
    void *mine = *text;
    *text = 0;
    __attribute__((cleanup(let_go_of_string))) void *string = type == CNS_STRING ? mine : 0;
    __attribute__((cleanup(let_go_of_name))) void *name = type == CNS_NAME ? mine : 0;
    __attribute__((cleanup(let_go_of_path))) void *path = type == CNS_PATH ? mine : 0;
    (void)string, (void)name, (void)path;
    return cns_copy_text(&mine, type);
}

/* Objects. */

void cns_find_function(cns_asked *function) {
    void *class = new_name(function->class), *name = new_name(function->name);
    function->found = classdb_get_method_bind(&class, &name, function->hash);
    forgets[CNS_NAME](&class);
    forgets[CNS_NAME](&name);
    if (!function->found) cns_not_in_godot(function->class, function->name);
}

void cns_find_single(cns_single *single) {
    void *name = new_name(single->class);
    single->found = global_get_singleton(&name);
    forgets[CNS_NAME](&name);
    if (!single->found) cns_not_in_godot(single->class, 0);
}

/* Godot sets what a variable like this refers to, and counts that. */
void cns_let_go_object(void **object) {
    if (*object) ref_set_object(object, 0);
}

static void close_object(uint64_t id) {
    void *object = (void *)id;
    cns_let_go_object(&object);
}

void *cns_keep_object(const cns_kind *kind, void **object) {
    cns_link *link = cns_new_link(kind, *object != 0, (uint64_t)*object);
    *object = 0;
    return link;
}

void *cns_share_object(const cns_kind *kind, void *object) {
    CNS_HELD_OBJECT void *mine = 0;
    ref_set_object(&mine, object);
    return cns_keep_object(kind, &mine);
}

void cns_give_object(void *to, const cns_link *link) {
    ref_set_object(to, (void *)link->id);
}

/* Says that it is complete. */
static void say_it_is_made(void *object) {
    static cns_asked notification = {"Object", "notification", 4023243586, 0};
    int64_t what = 0;
    uint8_t is_reversed = false;
    cns_call_godot(cns_found(&notification), object, (const void *const[]){&what, &is_reversed}, 0);
}

void *cns_make_object(cns_known *class) {
    void *object = classdb_construct_object3(cns_known_text(class));
    if (!object) cns_not_in_godot(class->text, 0);
    say_it_is_made(object);
    return object;
}

bool cns_is_a(void *object, cns_known *class) {
    static cns_asked is_class = {"Object", "is_class", 2619796661, 0};
    uint8_t is = false;
    cns_call_godot(cns_found(&is_class), object, (const void *const[]){cns_known_text(class)}, &is);
    return is;
}

/* Calls of scripts. */

/* One that waits, with its arguments after it. */
typedef struct cns_waiting {
    struct cns_waiting *next;
    const cns_called *called;
    _Alignas(16) char args[];
} waiting;

typedef struct {
    cns_script *script;
    const cns_called *called;
    void *args;
    const void *const *given;
    void *result;
} work;

static void take(void *with) {
    work *now = with;
    if (now->called->take) now->called->take(now->args, now->given);
}

static void run(void *with) {
    work *now = with;
    now->called->run(now->script, now->args, now->result);
}

static void take_and_run(void *with) {
    take(with);
    run(with);
}

/* Does something for a script that an error can end. */
static void guard(cns_script *script, void (*what)(void *), void *with) {
    script->active++;
    if (cns_guards(what, with)) script->has_failed = true;
    script->active--;
}

static void drop_args(const cns_called *called, void *args) {
    if (called->drop) called->drop(args);
}

static waiting *next_one(cns_script *script) {
    waiting *first = script->first;
    script->first = first->next;
    if (!script->first) script->last = 0;
    return first;
}

/* None of its functions is active now. So those that have waited come, one after the other. */
static void settle(cns_script *script) {
    while (script->first && !script->has_failed) {
        waiting *next = next_one(script);
        work now = {script, next->called, next->args, 0, 0};
        guard(script, run, &now);
        drop_args(next->called, next->args);
        free(next);
    }
    while (script->first) {
        waiting *next = next_one(script);
        drop_args(next->called, next->args);
        free(next);
    }
    if (script->has_fields && (script->has_failed || script->goes)) script->kind->drop(script);
    if (script->goes) free(script);
}

/* The node of a script is gone. */
static void end(cns_script *script) {
    script->goes = true;
    if (!script->active) settle(script);
}

/* Those whose node went away in another thread. The program can only free them in ours. */
static cns_script *gone_elsewhere;

static void end_those_from_elsewhere(void) {
    if (!__atomic_load_n(&gone_elsewhere, __ATOMIC_RELAXED)) return;
    cns_script *script = __atomic_exchange_n(&gone_elsewhere, 0, __ATOMIC_ACQUIRE);
    while (script) {
        cns_script *next = script->next_gone;
        end(script);
        script = next;
    }
}

/* The fields of the script are in another function that has not ended yet. */
static void wait_for_it(cns_script *script, const cns_called *called, const void *const *given) {
    waiting *new = calloc(1, sizeof *new + called->size);
    if (!new) cns_no_memory_at_all();
    new->called = called;
    work now = {script, called, new->args, given, 0};
    guard(script, take, &now);
    if (script->last)
        script->last->next = new;
    else
        script->first = new;
    script->last = new;
}

static void called_by_godot(void *instance, const void *name, void *with, const void *const *given, void *result) {
    (void)name;
    cns_script *script = instance;
    const cns_called *called = with;
    if (!cns_mine()) return not_called(script, called, "[R0042] Not called" IS_ELSEWHERE);
    end_those_from_elsewhere();
    if (script->has_failed) return;
    if (!script->has_fields) {
        if (called->gives) return not_called(script, called, "[R0042] Not called: Godot needs an answer at once, but another function of this script is changing its fields");
        return wait_for_it(script, called, given);
    }
    _Alignas(16) char args[called->size + 1];
    memset(args, 0, called->size);
    work now = {script, called, args, given, result};
    guard(script, take_and_run, &now);
    /* After an error, some can still be there. */
    if (script->has_failed) drop_args(called, args);
    if (!script->active) settle(script);
}

/* The scripts that Godot knows. */

typedef struct {
    const cns_script_kind *kind;
    void *name, *class;
    /* The names of what it calls. */
    void **calls;
} registered;

static registered *all;

static void make(void *with) {
    cns_script *script = with;
    script->kind->make(script);
}

/* A script for an object that is there. It has no fields yet. */
static cns_script *new_script(const registered *of, void *object) {
    cns_script *script = calloc(1, of->kind->size);
    if (!script) cns_no_memory_at_all();
    script->kind = of->kind;
    script->node = cns_number(object);
    return script;
}

/* Lets the program make its fields. */
static void fill(cns_script *script) {
    const cns_script_kind *kind = script->kind;
    if (!cns_mine()) {
        script->has_failed = true;
        return complain("[R0042] Not made" IS_ELSEWHERE, kind->name, kind->source, kind->line);
    }
    end_those_from_elsewhere();
    guard(script, make, script);
    settle(script);
}

static void *create(void *kind, uint8_t notifies) {
    registered *of = kind;
    void *object = classdb_construct_object3(&of->class);
    cns_script *script = new_script(of, object);
    object_set_instance(object, &of->name, script);
    if (notifies) say_it_is_made(object);
    fill(script);
    return object;
}

/* After a new version of the library was loaded, the nodes that are there get new scripts. */
static void *create_again(void *kind, void *object) {
    cns_script *script = new_script(kind, object);
    fill(script);
    return script;
}

static void forget(void *kind, void *instance) {
    (void)kind;
    cns_script *script = instance;
    if (cns_mine()) return end(script);
    script->next_gone = __atomic_load_n(&gone_elsewhere, __ATOMIC_RELAXED);
    while (!__atomic_compare_exchange_n(&gone_elsewhere, &script->next_gone, script, true, __ATOMIC_RELEASE, __ATOMIC_RELAXED)) {
    }
}

static void *find(void *kind, const void *name, uint32_t hash) {
    (void)hash;
    const registered *of = kind;
    for (size_t i = 0; i < of->kind->call_count; i++) {
        /* Equal names are the same in Godot. */
        if (of->calls[i] == *(void *const *)name) return (void *)&of->kind->calls[i];
    }
    return 0;
}

/* Fields in the editor. Each has a function that gives it, and one that changes it. */

/* A value as Godot has it. */
typedef union {
    int64_t whole;
    double number;
    uint8_t is;
    void *text;
    /* A group, of which the largest one has 16. */
    float numbers[16];
    int32_t wholes[16];
} value;

static int type_of(const cns_in_editor *field) {
    switch (field->form) {
    case CNS_FIELD_WHOLE:
    case CNS_FIELD_CHOICE:
    case CNS_FIELD_SET: return INT;
    case CNS_FIELD_FLOAT:
    case CNS_FIELD_FLOAT32: return FLOAT;
    case CNS_FIELD_BOOL: return BOOL;
    case CNS_FIELD_TEXT: return STRING;
    case CNS_FIELD_GROUP: return field->group.type;
    }
    return 0;
}

/* The place in Godot for a number of a group, as `Group::place` in `cns-godot` has it. */
static int place_of(const cns_in_editor *field, int at) {
    return field->group.is_turned && at < 9 ? at % 3 * 3 + at / 3 : at;
}

static bool fits(int64_t number) {
    return number == (int32_t)number;
}

static void complain_about_field(const cns_script *script, const cns_in_editor *field, const char *why) {
    const cns_script_kind *kind = script->kind;
    char name[strlen(kind->name) + strlen(field->name) + 2];
    snprintf(name, sizeof name, "%s.%s", kind->name, field->name);
    complain(why, name, kind->source, kind->line);
}

static void get_field(void *data, void *instance, const void *const *values, void *result) {
    (void)values;
    const cns_in_editor *field = data;
    const cns_script *script = instance;
    if (script->has_failed) return;
    if (!cns_mine()) return complain_about_field(script, field, "[R0042] Not read" IS_ELSEWHERE);
    if (!script->has_fields) return complain_about_field(script, field, "[R0042] Not read: a function of this script is changing its fields");
    const char *at = (const char *)script + field->at;
    switch (field->form) {
    case CNS_FIELD_WHOLE:
    case CNS_FIELD_CHOICE:
    case CNS_FIELD_SET: *(int64_t *)result = *(const int64_t *)at; break;
    case CNS_FIELD_FLOAT:
    case CNS_FIELD_FLOAT32: *(double *)result = *(const double *)at; break;
    case CNS_FIELD_BOOL: *(uint8_t *)result = *(const bool *)at; break;
    case CNS_FIELD_TEXT:
        cns_let_go_of(result, CNS_STRING);
        *(void **)result = cns_give_text(*(cns_text *const *)at, CNS_STRING);
        break;
    case CNS_FIELD_GROUP:
        for (int i = 0; i < field->group.count; i++) {
            int to = place_of(field, i);
            if (field->group.is_whole) {
                int64_t number = ((const int64_t *)at)[i];
                if (!fits(number)) complain_about_field(script, field, "[R0042] Not read: this number does not fit into 32 bits, as Godot has it");
                ((int32_t *)result)[to] = fits(number) ? (int32_t)number : 0;
            } else {
                ((float *)result)[to] = (float)((const double *)at)[i];
            }
        }
    }
}

typedef struct {
    cns_text **to;
    const void *from;
} new_field;

static void change_text(void *with) {
    const new_field *now = with;
    cns_text *new = cns_copy_text(now->from, CNS_STRING), *old = *now->to;
    *now->to = new;
    cns_drop_text(old);
}

static void set_field(void *data, void *instance, const void *const *values, void *result) {
    (void)result;
    const cns_in_editor *field = data;
    cns_script *script = instance;
    if (script->has_failed) return;
    if (!cns_mine()) return complain_about_field(script, field, "[R0042] Not changed" IS_ELSEWHERE);
    if (!script->has_fields) return complain_about_field(script, field, "[R0042] Not changed: a function of this script is changing its fields");
    char *at = (char *)script + field->at;
    const void *from = values[0];
    switch (field->form) {
    case CNS_FIELD_WHOLE:
    case CNS_FIELD_CHOICE:
    case CNS_FIELD_SET: {
        int64_t new = *(const int64_t *)from;
        if (new < field->low || new > field->high)
            return complain_about_field(script, field, "[R0042] Not changed: this number does not fit into the field");
        *(int64_t *)at = new;
        break;
    }
    case CNS_FIELD_FLOAT: *(double *)at = *(const double *)from; break;
    case CNS_FIELD_FLOAT32: *(double *)at = (float)*(const double *)from; break;
    case CNS_FIELD_BOOL: *(bool *)at = *(const uint8_t *)from != 0; break;
    case CNS_FIELD_TEXT: {
        new_field now = {(cns_text **)at, from};
        guard(script, change_text, &now);
        if (!script->active) settle(script);
        break;
    }
    case CNS_FIELD_GROUP:
        for (int i = 0; i < field->group.count; i++) {
            int with = place_of(field, i);
            if (field->group.is_whole)
                ((int64_t *)at)[i] = ((const int32_t *)from)[with];
            else
                ((double *)at)[i] = ((const float *)from)[with];
        }
    }
}

/* The same for somebody who has a value of any type. Godot has made sure that there are as many as it needs. */
static void get_any_field(void *data, void *instance, const void *const *values, int64_t count, void *result, void *error) {
    (void)count, (void)error;
    value found = {0};
    get_field(data, instance, values, &found);
    int type = type_of(data);
    get_variant_from_type_constructor(type)(result, &found);
    if (type == STRING) cns_let_go_of(&found.text, CNS_STRING);
}

static void set_any_field(void *data, void *instance, const void *const *values, int64_t count, void *result, void *error) {
    (void)error;
    if (count != 1) return;
    value new = {0};
    int type = type_of(data);
    /* This is right for a whole number and a Float, or for the types of texts, in both directions. */
    if (!variant_can_convert_strict(variant_get_type(values[0]), type))
        return complain_about_field(instance, data, "[R0042] Not changed: this value has another type than the field");
    get_variant_to_type_constructor(type)(&new, (void *)values[0]);
    set_field(data, instance, (const void *const[]){&new}, result);
    if (type == STRING) cns_let_go_of(&new.text, CNS_STRING);
}

static void register_field(const registered *of, const cns_in_editor *field) {
    enum { RANGE = 1, CHOICE = 2, SET = 6, IS_SAVED_AND_SHOWN = 6, IS_NORMAL = 1 };
    size_t length = strlen(field->name);
    char names[2][length + 5];
    memcpy(names[0], "get_", 4);
    memcpy(names[1], "set_", 4);
    for (int i = 0; i < 2; i++) memcpy(names[i] + 4, field->name, length + 1);

    char limits[64] = "";
    uint32_t hint = 0;
    if (field->form == CNS_FIELD_CHOICE) {
        hint = CHOICE;
    } else if (field->form == CNS_FIELD_SET) {
        hint = SET;
    } else if (field->form == CNS_FIELD_WHOLE && (field->low != INT64_MIN || field->high != INT64_MAX)) {
        hint = RANGE;
        snprintf(limits, sizeof limits, "%lld,%lld", (long long)field->low, (long long)field->high);
    }
    void *name = new_name(field->name), *getter = new_name(names[0]), *setter = new_name(names[1]), *nothing = 0;
    const char *hint_text = hint == CHOICE || hint == SET ? field->names : limits;
    void *hint_string = new_text(hint_text, (int64_t)strlen(hint_text), CNS_STRING);
    property info = {type_of(field), &name, &nothing, hint, &hint_string, IS_SAVED_AND_SHOWN};
    int form = 0;
    method get = {.name = &getter,
                  .data = (void *)field,
                  .call = get_any_field,
                  .call_directly = get_field,
                  .flags = IS_NORMAL,
                  .gives = true,
                  .result = &info};
    method set = {.name = &setter,
                  .data = (void *)field,
                  .call = set_any_field,
                  .call_directly = set_field,
                  .flags = IS_NORMAL,
                  .count = 1,
                  .values = &info,
                  .forms = &form};
    classdb_register_extension_class_method(library, &of->name, &get);
    classdb_register_extension_class_method(library, &of->name, &set);
    classdb_register_extension_class_property(library, &of->name, &info, &setter, &getter);
    cns_let_go_of(&hint_string, CNS_STRING);
    void **used[] = {&name, &getter, &setter};
    for (int i = 0; i < 3; i++) cns_let_go_of(used[i], CNS_NAME);
}

static void register_script(registered *of, const cns_script_kind *kind) {
    *of = (registered){kind, new_name(kind->name), new_name(kind->class), calloc(kind->call_count + 1, sizeof(void *))};
    if (!of->calls) cns_no_memory_at_all();
    for (size_t i = 0; i < kind->call_count; i++) of->calls[i] = new_name(kind->calls[i].name);
    class_info info = {
        .is_exposed = true,
        /* In the editor, such a node only has its fields, and nothing of the program runs for it. */
        .is_runtime = true,
        .create = create,
        .forget = forget,
        .create_again = create_again,
        .find = find,
        .call = called_by_godot,
        .kind = of,
    };
    classdb_register_extension_class6(library, &of->name, &of->class, &info);
    for (size_t i = 0; i < kind->field_count; i++) register_field(of, &kind->fields[i]);
}

/* The beginning and the end. */

static void show(const char *why, const char *calls, const char *function, const char *source, uint32_t line) {
    size_t size = strlen(why) + strlen(calls) + 2;
    char *both = malloc(size);
    if (both) snprintf(both, size, "%s\n%s", why, calls);
    print_script_error_with_message(why, both ? both : calls, function, source, (int32_t)line, true);
    free(both);
}

/* So it is also in the window of the editor. */
static void say(const char *text, size_t size) {
    static void (*print)(void *, const void *const *, int32_t);
    if (!print) {
        void *name = new_name("print");
        print = variant_get_ptr_utility_function(&name, 2648703342);
        cns_let_go_of(&name, CNS_NAME);
    }
    void *string = new_text(text, (int64_t)size, CNS_STRING);
    variant line;
    get_variant_from_type_constructor(STRING)(&line, &string);
    print(0, (const void *const[]){&line}, 1);
    variant_destroy(&line);
    cns_let_go_of(&string, CNS_STRING);
}

/* Godot is in the middle of its work then, so nothing of what it uses may be cleaned up. */
static _Noreturn void leave(int code) {
    fflush(0);
    _exit(code);
}

/* How far down the stack of this thread can grow. */
static char *end_of_stack(void) {
#if defined(__APPLE__)
    return (char *)pthread_get_stackaddr_np(pthread_self()) - pthread_get_stacksize_np(pthread_self());
#elif defined(_WIN32)
    uintptr_t end, start;
    GetCurrentThreadStackLimits(&end, &start);
    return (char *)end;
#else
    pthread_attr_t attributes;
    void *end = 0;
    size_t size;
    pthread_getattr_np(pthread_self(), &attributes);
    pthread_attr_getstack(&attributes, &end, &size);
    pthread_attr_destroy(&attributes);
    return end;
#endif
}

static void open_level(void *data, int level) {
    (void)data;
    if (level != SCENE_LEVEL) return;
    from_text = variant_get_ptr_constructor(NODE_PATH, 2);
    from_name = variant_get_ptr_constructor(STRING, 2);
    from_path = variant_get_ptr_constructor(STRING, 3);
    forgets[CNS_STRING] = variant_get_ptr_destructor(STRING);
    forgets[CNS_NAME] = variant_get_ptr_destructor(STRING_NAME);
    forgets[CNS_PATH] = variant_get_ptr_destructor(NODE_PATH);
    cns_close_object = close_object;
    cns_begin_as_guest(end_of_stack(), show, say, leave);
    all = calloc(cns_script_count + 1, sizeof *all);
    if (!all) cns_no_memory_at_all();
    for (size_t i = 0; i < cns_script_count; i++) register_script(&all[i], &cns_scripts[i]);
}

static void close_level(void *data, int level) {
    (void)data;
    if (level != SCENE_LEVEL) return;
    end_those_from_elsewhere();
    for (size_t i = cns_script_count; i-- > 0;) {
        registered *of = &all[i];
        classdb_unregister_extension_class(library, &of->name);
        for (size_t k = 0; k < of->kind->call_count; k++) cns_let_go_of(&of->calls[k], CNS_NAME);
        free(of->calls);
        cns_let_go_of(&of->name, CNS_NAME);
        cns_let_go_of(&of->class, CNS_NAME);
    }
    free(all);
    for (; known_texts; known_texts = known_texts->next) {
        cns_let_go_of(&known_texts->made, known_texts->type);
        known_texts->is_made = false;
    }
#ifdef CNS_WATCH
    size_t used = cns_memory - cns_unused();
    if (cns_objects || used) fprintf(stderr, "%lld objects and %zu bytes are left\n", (long long)cns_objects, used);
#endif
}

/* The only function that Godot sees in the library. It gives all others that Godot has. */
SHOWN uint8_t cns_godot(void *(*get)(const char *name), void *mine, start *first);

uint8_t cns_godot(void *(*get)(const char *name), void *mine, start *first) {
    library = mine;
    const char *missing = 0;
#define LOAD(type, name, params) \
    name = (__typeof__(name))get(#name); \
    if (!name) missing = #name;
    NEEDS(LOAD)
#define LOAD_AS(to, name) \
    to = (__typeof__(to))get(#name); \
    if (!to) missing = #name;
    LOAD_AS(cns_call_godot, object_method_bind_ptrcall)
    LOAD_AS(cns_object_with, object_get_instance_from_id)
    LOAD_AS(cns_number_of, object_get_instance_id)
    if (missing) {
        fprintf(stderr, "error: this version of Godot has no `%s`, which the program needs\n", missing);
        return false;
    }
    first->first_level = SCENE_LEVEL;
    first->open = open_level;
    first->close = close_level;
    return true;
}
