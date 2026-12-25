/* What every native program starts with: Strings, Lists, Maps, the active calls, and the
   functions that are in Rust. `lib.rs` has the other side of it.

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

/* Memory. The program says in CNS_MEMORY how much it may use. What counts is the size of all
   objects, with about as much for each as `malloc` needs itself.

   The tests define CNS_WATCH: then all objects are counted, what was freed is overwritten, and
   so is what comes after an object. So mistakes with memory show. */

enum { CNS_OBJECT = 16 };

static size_t cns_used;

/* Stops the program if there is no room for this many bytes more. */
static inline void cns_check(size_t size) {
    if (cns_rare(size > CNS_MEMORY - cns_used)) cns_no_memory();
}

static inline void cns_charge(size_t size) {
    cns_check(size);
    cns_used += size;
}

#ifdef CNS_WATCH
static int64_t cns_objects;

typedef struct {
    size_t size;
    bool freed;
    _Alignas(max_align_t) unsigned char bytes[];
} cns_watched;

enum { CNS_AFTER = 64 };

static void *cns_allocate(size_t size) {
    cns_charge(size + CNS_OBJECT);
    cns_watched *object = malloc(sizeof(cns_watched) + size + CNS_AFTER);
    if (!object) cns_no_memory();
    object->size = size;
    object->freed = false;
    cns_objects++;
    memset(object->bytes, 0xA5, size);
    memset(object->bytes + size, 0xFD, CNS_AFTER);
    return object->bytes;
}

static void cns_free(void *bytes, size_t size) {
    cns_watched *object = (cns_watched *)((char *)bytes - offsetof(cns_watched, bytes));
    const char *wrong = object->freed ? "freed twice" : object->size != size ? "freed as another size" : 0;
    for (int i = 0; !wrong && i < CNS_AFTER; i++)
        if (object->bytes[size + i] != 0xFD) wrong = "written after an object";
    if (wrong) {
        fprintf(stderr, "%s\n", wrong);
        abort();
    }
    object->freed = true;
    cns_objects--;
    cns_used -= size + CNS_OBJECT;
    /* It is not given back, so that whoever still uses it finds this. The system takes large
       ones back at once, and then using them is an error of its own. */
    memset(object->bytes, 0xDD, size);
    if (size > 1 << 20) free(object);
}

static void *cns_resize(void *bytes, size_t from, size_t to) {
    void *larger = cns_allocate(to);
    memcpy(larger, bytes, from < to ? from : to);
    cns_free(bytes, from);
    return larger;
}
#else
static inline void *cns_allocate(size_t size) {
    cns_charge(size + CNS_OBJECT);
    void *object = malloc(size);
    if (cns_rare(!object)) cns_no_memory();
    return object;
}

static inline void cns_free(void *object, size_t size) {
    cns_used -= size + CNS_OBJECT;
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

/* For the library, which fills in the bytes. */
cns_text *cns_new_text(size_t size) {
    cns_text *text = cns_allocate(sizeof(cns_text) + size);
    text->refs = 1;
    text->size = (int64_t)size;
    text->length = -1;
    return text;
}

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

static void cns_free_map(cns_list *map);

static inline void *cns_share(void *list) {
    ((cns_list *)list)->refs++;
    return list;
}

/* The bytes of a List with memory for this many elements. */
static size_t cns_list_size(const cns_kind *kind, int64_t room) {
    size_t items;
    if (__builtin_mul_overflow((size_t)room, kind->item, &items) || items > PTRDIFF_MAX / 2)
        cns_no_memory();
    return sizeof(cns_list) + items;
}

/* Frees the memory of a List or Map, but not what it refers to. */
static void cns_free_memory(cns_list *list) {
    if (list->kind->is_map) cns_free_map(list);
    else cns_free(list, cns_list_size(list->kind, list->room));
}

/* Frees without recursion, as Lists can be nested deeper than the stack can go. */
static __attribute__((noinline, unused)) void cns_free_list(cns_list *list) {
    static cns_list *waiting;
    static bool busy;
    if (!list->kind->nests) {
        if (list->kind->drop) list->kind->drop(list);
        cns_free_memory(list);
        return;
    }
    list->next = waiting;
    waiting = list;
    if (busy) return;
    busy = true;
    while ((list = waiting)) {
        waiting = list->next;
        list->kind->drop(list);
        cns_free_memory(list);
    }
    busy = false;
}

static inline void cns_drop(void *list) {
    if (list && --((cns_list *)list)->refs == 0) cns_free_list(list);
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
    list = cns_resize(list, cns_list_size(list->kind, list->room), cns_list_size(list->kind, room));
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

enum { CNS_SMALL_MAP = 8 };

/* What makes the hashes different in each run. Otherwise, somebody could choose keys that all have
   the same one, which makes a Map slow. */
uint64_t cns_secret[2];

static inline uint32_t cns_hash_number(int64_t key) {
    unsigned __int128 all = (unsigned __int128)((uint64_t)key ^ cns_secret[0]) * cns_secret[1];
    return (uint32_t)(all >> 64) ^ (uint32_t)all;
}

static inline size_t cns_map_size(const cns_kind *kind, int64_t room) {
    /* The positions in the index have 32 bits. That many need more than any computer has. */
    size_t items;
    if (room > INT32_MAX || __builtin_mul_overflow((size_t)room, kind->item, &items)) cns_no_memory();
    return sizeof(cns_map) + items;
}

static inline size_t cns_index_size(int64_t room) {
    return room > CNS_SMALL_MAP ? 2 * room * sizeof(uint64_t) : 0;
}

static inline cns_entry *cns_entry_at(const cns_map *map, int64_t at) {
    return (cns_entry *)((char *)(map + 1) + at * map->head.kind->item);
}

/* The position of a key, or -1. */
static inline __attribute__((always_inline)) int64_t cns_search(const cns_map *map, cns_key key,
                                                                uint32_t hash, bool is_text) {
#define CNS_IS_KEY(entry)                                                         \
    ((entry)->there && (is_text ? cns_same_text((entry)->key.text, key.text)      \
                                : (entry)->key.number == key.number))
    if (!map->index) {
        for (int64_t at = 0; at < map->used; at++) {
            const cns_entry *entry = cns_entry_at(map, at);
            if (entry->hash == hash && CNS_IS_KEY(entry)) return at;
        }
        return -1;
    }
    uint32_t mask = 2 * map->head.room - 1;
    for (uint32_t i = hash & mask;; i = (i + 1) & mask) {
        uint64_t found = map->index[i];
        if (!found) return -1;
        if (found >> 32 != hash) continue;
        int64_t at = (int64_t)(uint32_t)found - 1;
        if (CNS_IS_KEY(cns_entry_at(map, at))) return at;
    }
#undef CNS_IS_KEY
}

static __attribute__((noinline, unused)) int64_t cns_find_number(const cns_map *map, int64_t key,
                                                                 uint32_t hash) {
    return cns_search(map, (cns_key){.number = key}, hash, false);
}

static __attribute__((noinline, unused)) int64_t cns_find_text(const cns_map *map, cns_text *key,
                                                               uint32_t hash) {
    return cns_search(map, (cns_key){.text = key}, hash, true);
}

static void cns_note_position(cns_map *map, uint32_t hash, int64_t at) {
    uint32_t mask = 2 * map->head.room - 1;
    uint32_t i = hash & mask;
    while (map->index[i]) i = (i + 1) & mask;
    map->index[i] = (uint64_t)hash << 32 | (uint32_t)(at + 1);
}

/* Makes the index, for the memory that there is now. */
static void cns_make_index(cns_map *map) {
    size_t size = cns_index_size(map->head.room);
    map->index = 0;
    if (!size) return;
    map->index = cns_allocate(size);
    memset(map->index, 0, size);
    for (int64_t at = 0; at < map->used; at++) {
        const cns_entry *entry = cns_entry_at(map, at);
        if (entry->there) cns_note_position(map, entry->hash, at);
    }
}

static void cns_free_map(cns_list *list) {
    cns_map *map = (cns_map *)list;
    if (map->index) cns_free(map->index, cns_index_size(map->head.room));
    cns_free(map, cns_map_size(map->head.kind, map->head.room));
}

/* A new Map with these entries, and memory for `room`. All positions stay the same. */
static cns_map *cns_copy_map(cns_map *map, int64_t room) {
    const cns_kind *kind = map->head.kind;
    cns_map *copy = cns_allocate(cns_map_size(kind, room));
    memcpy(copy, map, sizeof(cns_map) + map->used * kind->item);
    copy->head.refs = 1;
    copy->head.room = room;
    cns_make_index(copy);
    if (kind->share) kind->share(&copy->head);
    /* There are others, so this is not the last one. */
    map->head.refs--;
    return copy;
}

#define cns_own_map(owned, place)                                          \
    do {                                                                   \
        if (cns_rare(owned->head.refs > 1)) {                              \
            frame.at = place;                                              \
            owned = (void *)cns_copy_map(&owned->map, owned->head.room);   \
        }                                                                  \
    } while (0)

/* Adds an entry for a key that is not there yet. It gets the Map with memory for its values. */
static __attribute__((noinline, unused)) cns_map *cns_add_entry(cns_map *map, cns_key key,
                                                                uint32_t hash) {
    int64_t room = map->head.room;
    if (map->used == room) room = room ? 2 * room : 4;
    if (map->head.refs > 1) {
        map = cns_copy_map(map, room);
    } else if (room > map->head.room) {
        const cns_kind *kind = map->head.kind;
        if (map->index) cns_free(map->index, cns_index_size(map->head.room));
        map->index = 0;
        map = cns_resize(map, cns_map_size(kind, map->head.room), cns_map_size(kind, room));
        map->head.room = room;
        cns_make_index(map);
    }
    int64_t at = map->used++;
    map->head.size++;
    if (map->index) cns_note_position(map, hash, at);
    *cns_entry_at(map, at) = (cns_entry){hash, true, key};
    return map;
}

/* Makes a gap of an entry whose key and values are gone. Closing it at once would take long for
   a large Map. Waiting until half of it is gaps keeps the average cost of removing low. */
static __attribute__((noinline, unused)) cns_map *cns_remove_entry(cns_map *map, int64_t at) {
    cns_entry_at(map, at)->there = false;
    map->head.size--;
    if (map->used <= 2 * map->head.size + 16) return map;
    const cns_kind *kind = map->head.kind;
    int64_t room = 4;
    while (room < map->head.size) room *= 2;
    cns_map *closed = cns_allocate(cns_map_size(kind, room));
    *closed = *map;
    closed->used = 0;
    closed->head.room = room;
    for (int64_t from = 0; from < map->used; from++) {
        const cns_entry *entry = cns_entry_at(map, from);
        if (entry->there) memcpy(cns_entry_at(closed, closed->used++), entry, kind->item);
    }
    cns_make_index(closed);
    cns_free_map(&map->head);
    return closed;
}

/* A List with memory for as many elements as a Map has. */
static __attribute__((noinline, unused)) cns_list *cns_list_for(const cns_kind *kind, int64_t size) {
    cns_list *list = cns_allocate(cns_list_size(kind, size));
    *list = (cns_list){.refs = 1, .size = size, .room = size, .kind = kind};
    return list;
}

/* For the library, which makes Lists, and Maps with Strings as their keys. */

size_t cns_left(void) {
    return CNS_MEMORY - cns_used;
}

cns_list *cns_new_list(const cns_kind *kind) {
    cns_list *list = cns_allocate(cns_list_size(kind, 0));
    *list = (cns_list){.refs = 1, .kind = kind};
    return list;
}

cns_map *cns_new_map(const cns_kind *kind) {
    cns_map *map = cns_allocate(cns_map_size(kind, 0));
    *map = (cns_map){.head = {.refs = 1, .kind = kind}};
    return map;
}

cns_list *cns_add_item(cns_list *list, const void *item) {
    size_t size = list->kind->item;
    if (list->size == list->room) list = cns_grow(list);
    memcpy((char *)(list + 1) + list->size++ * size, item, size);
    return list;
}

cns_map *cns_add_field(cns_map *map, cns_text *key, uint32_t hash, const void *values) {
    map = cns_add_entry(map, (cns_key){.text = key}, hash);
    memcpy(cns_entry_at(map, map->used - 1) + 1, values, map->head.kind->item - sizeof(cns_entry));
    return map;
}

/* The entry with this key, or 0. */
const cns_entry *cns_field(const cns_map *map, cns_text *key, uint32_t hash) {
    int64_t at = cns_find_text(map, key, hash);
    return at < 0 ? 0 : cns_entry_at(map, at);
}

void cns_done_with_text(cns_text *text) {
    cns_drop_text(text);
}

void cns_done_with(cns_list *object) {
    cns_drop(object);
}

/* Numbers. */

static inline int64_t cns_float_to_int(double value, bool *fits) {
    /* Both limits are exact powers of two, and NaN is not between them. */
    *fits = value >= -0x1p63 && value < 0x1p63;
    return *fits ? (int64_t)value : 0;
}

#endif
