/* What the C of every native program starts with: Strings, Lists, Maps, the active calls, and the
   functions that are in Rust. `lib.rs` has the other side of those. Here is what has to be fast,
   so that it can become a part of each function. The rest is in `cns.c`.

   A String, List or Map counts how many places refer to it, and is freed with the last one.
   Whoever changes a List or Map makes a copy first if there are others. So programs cannot tell
   that it is shared, as in the VM. */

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
extern const cns_frame *cns_top;
/* How far down the stack may grow. */
extern char *cns_limit;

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
    /* In characters, or less than 0 until somebody asks. */
    int64_t length;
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

/* What the language calls is not here: the C of a program declares what it needs of that. */

_Noreturn void cns_overflow(void);
_Noreturn void cns_divided_by_zero(void);
_Noreturn void cns_too_deep(void);
_Noreturn void cns_not_an_int(void);
_Noreturn void cns_no_memory(void);
_Noreturn void cns_no_position(int64_t at, int64_t size);
_Noreturn void cns_no_key(void);
_Noreturn void cns_not_true(const cns_text *condition);

void cns_print_int(int64_t value);
void cns_print_float(double value);
void cns_print_bool(bool value);
void cns_print_text(const cns_text *value);
cns_text *cns_format(const cns_part *parts, size_t count);
uint32_t cns_hash_text(const cns_text *text);

void cns_sort_ints(int64_t *items, size_t count);
void cns_sort_floats(double *items, size_t count);
void cns_sort_decimals(int64_t (*items)[2], size_t count);
void cns_sort_texts(cns_text **items, size_t count);

/* Memory. The program says how much it may use. What counts is the size of all objects, with
   about as much for each as `malloc` needs itself.

   The tests define CNS_WATCH: then all objects are counted, what was freed is overwritten, and
   so is what comes after an object. So mistakes with memory show. */

enum { CNS_OBJECT = 16 };

/* How many bytes it can still use. */
extern size_t cns_left;

/* Takes this many, or stops the program. */
static inline void cns_charge(size_t size) {
    if (cns_rare(size > cns_left)) cns_no_memory();
    cns_left -= size;
}

#ifdef CNS_WATCH
extern int64_t cns_objects;

void *cns_allocate(size_t size);
void cns_free(void *object, size_t size);
void *cns_resize(void *object, size_t from, size_t to);
#else
static inline void *cns_allocate(size_t size) {
    cns_charge(size + CNS_OBJECT);
    void *object = malloc(size);
    if (cns_rare(!object)) cns_no_memory();
    return object;
}

static inline void cns_free(void *object, size_t size) {
    cns_left += size + CNS_OBJECT;
    free(object);
}

/* Only ever makes it larger. */
static inline void *cns_resize(void *object, size_t from, size_t to) {
    cns_charge(to - from);
    void *larger = realloc(object, to);
    if (cns_rare(!larger)) cns_no_memory();
    return larger;
}
#endif

/* Strings. Those in the source start with a reference that is never given back, and so are
   never freed. */

static inline cns_text *cns_share_text(cns_text *text) {
    text->refs++;
    return text;
}

static inline void cns_drop_text(cns_text *text) {
    if (text && --text->refs == 0) cns_free(text, sizeof(cns_text) + text->size);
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

/* What is the same for all Lists or Maps of a type. */
typedef struct cns_kind {
    /* The size of an element. */
    size_t item;
    /* Count all objects in the elements up or down. Missing if there are none. */
    void (*share)(cns_list *);
    void (*drop)(cns_list *);
    /* Whether there are other Lists or Maps in it. */
    bool nests;
    bool is_map;
} cns_kind;

/* Frees one that nothing refers to any more. */
void cns_free_list(cns_list *list);
/* A new List that says it has this many elements, which are still missing. */
cns_list *cns_list_for(const cns_kind *kind, int64_t size);

static inline void *cns_share(void *list) {
    ((cns_list *)list)->refs++;
    return list;
}

static inline void cns_drop(void *list) {
    if (list && --((cns_list *)list)->refs == 0) cns_free_list(list);
}

/* The bytes of a List with memory for this many elements. */
static inline size_t cns_list_size(const cns_kind *kind, int64_t room) {
    size_t items;
    if (__builtin_mul_overflow((size_t)room, kind->item, &items) || items > PTRDIFF_MAX / 2)
        cns_no_memory();
    return sizeof(cns_list) + items;
}

/* These two are here although they are not short: if the C compiler sees that they leave other
   Lists alone, it can move reading them out of a loop. That makes some programs a third faster. */

/* A copy with memory for `room` elements, for whoever wants to change one that is shared. */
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

/* Makes room for more elements, and a copy if it is shared. */
static __attribute__((noinline, unused)) cns_list *cns_grow(cns_list *list) {
    int64_t room = list->size < 2 ? 4 : 2 * list->size;
    if (list->refs > 1) return cns_copy(list, room);
    list = cns_resize(list, cns_list_size(list->kind, list->room), cns_list_size(list->kind, room));
    list->room = room;
    return list;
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

/* Maps. All start with this, and then come the entries, in the order in which they were added.
   A removed one leaves a gap, so that no other one changes its position. */

typedef union {
    /* An Int, or anything else that is one here, or a Bool. */
    int64_t number;
    cns_text *text;
} cns_key;

/* The values come right after it. */
typedef struct {
    uint32_t hash;
    /* False in a gap. */
    bool there;
    cns_key key;
} cns_entry;

typedef struct {
    /* `size` counts the entries without the gaps, and `room` those there is memory for. */
    cns_list head;
    /* How many there are with the gaps. */
    int64_t used;
    /* Where the entry of a key is: its hash in the upper half, and its position + 1 in the
       lower one, or 0 if nothing is there. The search starts at the lower bits of the hash. There
       are twice as many places as entries, so it always finds a free one. Missing in small
       Maps, where looking at each entry is as fast. */
    uint64_t *index;
} cns_map;

/* What makes the hashes different in each run. Otherwise, somebody could choose keys that all have
   the same one, which makes a Map slow. */
extern uint64_t cns_secret[2];

static inline uint32_t cns_hash_number(int64_t key) {
    unsigned __int128 all = (unsigned __int128)((uint64_t)key ^ cns_secret[0]) * cns_secret[1];
    return (uint32_t)(all >> 64) ^ (uint32_t)all;
}

/* The position of a key with this hash, or -1. */
int64_t cns_find_number(const cns_map *map, int64_t key, uint32_t hash);
int64_t cns_find_text(const cns_map *map, cns_text *key, uint32_t hash);
/* Adds an entry for a key that is not there yet. It gets the Map with memory for its values. */
cns_map *cns_add_entry(cns_map *map, cns_key key, uint32_t hash);
/* Makes a gap of an entry whose key and values are gone. */
cns_map *cns_remove_entry(cns_map *map, int64_t at);
/* A new Map with these entries, and memory for `room`. All positions stay the same. */
cns_map *cns_copy_map(cns_map *map, int64_t room);

#define cns_own_map(owned, place)                                          \
    do {                                                                   \
        if (cns_rare(owned->head.refs > 1)) {                              \
            frame.at = place;                                              \
            owned = (void *)cns_copy_map(&owned->map, owned->head.room);   \
        }                                                                  \
    } while (0)

/* Numbers. */

static inline int64_t cns_float_to_int(double value, bool *fits) {
    /* Both limits are exact powers of two, and NaN is not between them. */
    *fits = value >= -0x1p63 && value < 0x1p63;
    return *fits ? (int64_t)value : 0;
}

#endif
