/* What every native program starts with: Strings, Lists, the active calls, and the functions
   that are in Rust. `lib.rs` has the other side of it.

   A String or List counts how many places refer to it, and is freed with the last one. Whoever
   changes a List makes a copy first if there are others. So programs cannot tell that it is
   shared, as in the VM. */

#ifndef CNS_H
#define CNS_H

#include <math.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define cns_rare(condition) __builtin_expect(!!(condition), 0)

/* The active calls. Each function that calls others, or can stop the program, has a frame. */

typedef struct {
    uint32_t line, column;
} cns_place;

typedef struct {
    const char *name;
    /* Missing in the standard library, which is not shown. */
    const char *source;
    const cns_place *places;
} cns_function;

typedef struct cns_frame {
    const struct cns_frame *up;
    const cns_function *function;
    /* Which of the places it is at. */
    uint32_t at;
} cns_frame;

/* The innermost call. */
const cns_frame *cns_top;
/* How far down the stack may grow. */
char *cns_limit;

/* Stops the program at a place in the current function. */
#define cns_stop(place, why) \
    do {                     \
        frame.at = place;    \
        why;                 \
    } while (0)

#define cns_needs_stack(bytes) \
    if (cns_rare((char *)__builtin_frame_address(0) < cns_limit + (bytes))) cns_too_deep()

/* The functions in Rust. */

typedef struct {
    int64_t refs;
    /* In bytes. */
    int64_t size;
    char bytes[];
} cns_text;

typedef struct {
    enum { CNS_INT, CNS_FLOAT, CNS_BOOL, CNS_TEXT } kind;
    union {
        int64_t i;
        double f;
        bool b;
        const cns_text *t;
    };
} cns_part;

int cns_start(void (*program)(void));

_Noreturn void cns_overflow(void);
_Noreturn void cns_divided_by_zero(void);
_Noreturn void cns_too_deep(void);
_Noreturn void cns_not_an_int(void);
_Noreturn void cns_no_memory(void);
_Noreturn void cns_no_position(int64_t at, int64_t size);
_Noreturn void cns_not_true(const cns_text *condition);

void cns_print_int(int64_t value);
void cns_print_float(double value);
void cns_print_bool(bool value);
void cns_print_text(const cns_text *value);
cns_text *cns_format(const cns_part *parts, size_t count);

void cns_sort_ints(int64_t *items, size_t count);
void cns_sort_floats(double *items, size_t count);
void cns_sort_texts(cns_text **items, size_t count);

/* Memory. The tests define CNS_WATCH: then all objects are counted, what was freed is
   overwritten, and so is what comes after an object. So mistakes with memory show. */

#ifdef CNS_WATCH
static int64_t cns_objects;

typedef struct {
    size_t size;
    bool freed;
    _Alignas(max_align_t) unsigned char bytes[];
} cns_watched;

enum { CNS_AFTER = 64 };

static void *cns_allocate(size_t size) {
    cns_watched *object = malloc(sizeof(cns_watched) + size + CNS_AFTER);
    if (!object) cns_no_memory();
    object->size = size;
    object->freed = false;
    cns_objects++;
    memset(object->bytes, 0xA5, size);
    memset(object->bytes + size, 0xFD, CNS_AFTER);
    return object->bytes;
}

static void cns_free(void *bytes) {
    cns_watched *object = (cns_watched *)((char *)bytes - offsetof(cns_watched, bytes));
    bool written = false;
    for (int i = 0; i < CNS_AFTER; i++) written |= object->bytes[object->size + i] != 0xFD;
    if (object->freed || written) {
        fprintf(stderr, "%s\n", written ? "written after an object" : "freed twice");
        abort();
    }
    object->freed = true;
    cns_objects--;
    /* It is not given back, so that whoever still uses it finds this. */
    memset(object->bytes, 0xDD, object->size);
}

static void *cns_resize(void *bytes, size_t size) {
    cns_watched *object = (cns_watched *)((char *)bytes - offsetof(cns_watched, bytes));
    void *larger = cns_allocate(size);
    memcpy(larger, bytes, object->size < size ? object->size : size);
    cns_free(bytes);
    return larger;
}
#else
static inline void *cns_allocate(size_t size) {
    void *object = malloc(size);
    if (cns_rare(!object)) cns_no_memory();
    return object;
}

static inline void cns_free(void *object) { free(object); }

static inline void *cns_resize(void *object, size_t size) {
    void *larger = realloc(object, size);
    if (cns_rare(!larger)) cns_no_memory();
    return larger;
}
#endif

/* Strings. Those in the source start with a reference that is never given back, and so are
   never freed. */

/* For the library, which fills in the bytes. */
cns_text *cns_new_text(size_t size) {
    cns_text *text = cns_allocate(sizeof(cns_text) + size);
    text->refs = 1;
    text->size = (int64_t)size;
    return text;
}

static inline cns_text *cns_share_text(cns_text *text) {
    text->refs++;
    return text;
}

static inline void cns_drop_text(cns_text *text) {
    if (text && --text->refs == 0) cns_free(text);
}

static inline bool cns_same_text(const cns_text *a, const cns_text *b) {
    return a->size == b->size && memcmp(a->bytes, b->bytes, a->size) == 0;
}

/* In UTF-8, the order of the bytes is that of the characters. */
static inline int64_t cns_compare_texts(const cns_text *a, const cns_text *b) {
    int order = memcmp(a->bytes, b->bytes, a->size < b->size ? a->size : b->size);
    return order ? order : a->size - b->size;
}

/* Lists. All start with this, and then come the elements. */

typedef struct cns_list {
    union {
        int64_t refs;
        /* The next one to free, once there are no references. */
        struct cns_list *next;
    };
    int64_t size;
    /* How many elements there is memory for. */
    int64_t room;
    const struct cns_kind *kind;
} cns_list;

/* What is the same for all Lists of a type. */
typedef struct cns_kind {
    /* The size of an element. */
    size_t item;
    /* Count all Strings and Lists in the elements up or down. Missing if there are none. */
    void (*share)(cns_list *);
    void (*drop)(cns_list *);
    /* Whether there are other Lists in it. */
    bool nests;
} cns_kind;

static inline void *cns_share(void *list) {
    ((cns_list *)list)->refs++;
    return list;
}

/* Frees without recursion, as Lists can be nested deeper than the stack can go. */
static __attribute__((noinline, unused)) void cns_free_list(cns_list *list) {
    static cns_list *waiting;
    static bool busy;
    if (!list->kind->nests) {
        if (list->kind->drop) list->kind->drop(list);
        cns_free(list);
        return;
    }
    list->next = waiting;
    waiting = list;
    if (busy) return;
    busy = true;
    while ((list = waiting)) {
        waiting = list->next;
        list->kind->drop(list);
        cns_free(list);
    }
    busy = false;
}

static inline void cns_drop(void *list) {
    if (list && --((cns_list *)list)->refs == 0) cns_free_list(list);
}

static size_t cns_list_size(const cns_kind *kind, int64_t room) {
    size_t items;
    if (__builtin_mul_overflow((size_t)room, kind->item, &items) || items > PTRDIFF_MAX / 2)
        cns_no_memory();
    return sizeof(cns_list) + items;
}

static __attribute__((noinline, unused)) cns_list *cns_copy(cns_list *list, int64_t room) {
    cns_list *copy = cns_allocate(cns_list_size(list->kind, room));
    memcpy(copy, list, sizeof(cns_list) + list->size * list->kind->item);
    copy->refs = 1;
    copy->room = room;
    if (copy->kind->share) copy->kind->share(copy);
    /* There are others, so this is not the last one. */
    list->refs--;
    return copy;
}

/* Makes sure that nothing else refers to a List, before it changes. The place is only noted if
   there is something to do, as this is in the shortest loops. */
#define cns_own(list, place)                                       \
    do {                                                           \
        if (cns_rare(list->head.refs > 1)) {                       \
            frame.at = place;                                      \
            list = (void *)cns_copy(&list->head, list->head.size); \
        }                                                          \
    } while (0)

static __attribute__((noinline, unused)) cns_list *cns_grow(cns_list *list) {
    int64_t room = list->size < 2 ? 4 : 2 * list->size;
    if (list->refs > 1) return cns_copy(list, room);
    list = cns_resize(list, cns_list_size(list->kind, room));
    list->room = room;
    return list;
}

/* The same, with memory for one more element. */
#define cns_make_room(list, place)                                                  \
    do {                                                                            \
        if (cns_rare(list->head.refs > 1 || list->head.size == list->head.room)) { \
            frame.at = place;                                                       \
            list = (void *)cns_grow(&list->head);                                   \
        }                                                                           \
    } while (0)

/* Moves the elements from a position on. */
static inline void cns_shift(void *list, int64_t from, int64_t by) {
    cns_list *moved = list;
    size_t item = moved->kind->item;
    char *start = (char *)(moved + 1) + from * item;
    memmove(start + by * (ptrdiff_t)item, start, (moved->size - from) * item);
    moved->size += by;
}

/* Numbers. */

static inline int64_t cns_float_to_int(double value, bool *fits) {
    /* Both limits are exact powers of two, and NaN is not between them. */
    *fits = value >= -0x1p63 && value < 0x1p63;
    return *fits ? (int64_t)value : 0;
}

#endif
