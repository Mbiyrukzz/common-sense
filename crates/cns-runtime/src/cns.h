/* What the C of every native program starts with: Strings, Lists, Maps, tasks, the active calls, and
   the functions that are in Rust. `lib.rs` has the other side of those. Here is what has to be fast,
   so that it can become a part of each function. The rest is in `cns.c` and `cns_tasks.c`.

   A String, List or Map counts how many places refer to it, and is freed with the last one.
   Whoever changes a List or Map makes a copy first if there are others. So programs cannot tell
   that it is shared, as in the VM. There is more about that at `cns_count_up`.

   An error can end only the request that a task works for, while the program goes on. Then the calls
   of the task end where they are, as with an exception in C++, and each variable with CNS_HELD frees
   what is in it. So whatever can stop the program must leave everything here as it was before, or in
   a variable like that. */

#ifndef CNS_H
#define CNS_H

#include <math.h>
#ifndef __wasm__
#include <signal.h>
#endif
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef __wasm__
/* In a browser, nobody can change to another stack. */
#define CNS_RETURNS
#elif !defined(__EXCEPTIONS)
#error "this needs -fexceptions, as an error in a request would free nothing without it"
#endif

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
    /* Which of the places it is at. With CNS_STARTED, that is where it started the task to which the
       calls before this one belong. */
    uint32_t at;
} cns_frame;

#define CNS_STARTED (UINT32_C(1) << 31)

/* What each function needs of the task that it runs in. A task can go on in another thread, and the C
   compiler does not know that. So nothing here belongs to a thread: in a program with tasks, each
   function gets a pointer to this from whoever calls it. */
typedef struct {
    /* The innermost call. */
    const cns_frame *top;
    /* How far down the stack may grow. */
    char *limit;
    /* How many steps are left of this turn: calls, loops, and uses of channels and files. */
    int64_t turn;
    /* Whether the functions of the task have to return, as it has been stopped. */
    bool stopping;
    /* Whether it has let others go on that wait for a thread. This one calls another thread for them once its turn
       ends, but C can take long until then. */
    bool leaves_some;
    /* Only with CNS_RETURNS, see `cns_saved`: whether they return because it has to wait, and whether they are called again to go on
       where they were. */
    bool pauses, comes_back;
    /* How many functions of others in C are active. As long as this is not 0, no other task has its turn
       in this thread, and an error stops the whole program: nobody knows what the stack of C looks like. */
    int in_c;
} cns_here;

/* Calls another thread for them. */
void cns_call_for_others(cns_here *me);
/* The same before something of the library that can take long, also if nobody else looks at the clock and at what happens
   outside. If other tasks need the first thread, this one goes on in another. So it can be stopped here. */
void cns_takes_long(cns_here *me);

/* That of the task that runs in this thread, for whoever does not get it, or 0 if this is not a thread of
   the program. */
cns_here *cns_mine(void);

/* The C of a program that starts no tasks defines CNS_NO_TASKS. There is only this one, so nobody has to
   get it. */
#ifdef CNS_NO_TASKS
#define cns_me (&cns_main.here)
#endif

/* Stops the program, or only the request, at a place in the current function. */
#define cns_stop(place, why) \
    do {                     \
        frame.at = place;    \
        why;                 \
    } while (0)

#define cns_needs_stack(bytes) \
    if (cns_rare((char *)__builtin_frame_address(0) < cns_me->limit + (bytes))) cns_too_deep()

/* The functions in Rust. */

/* A String. Bytes are the same, but nobody asks for characters. */
typedef struct {
    /* See `cns_count_up`. */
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
/* Before that, what `main` was given. */
void cns_know_arguments(int count, char *const *args);
/* The same for one in a browser, before its first call and after its last one. */
void cns_open_page(void);
_Noreturn void cns_close_page(void);
/* For tests: lets the environment decide about the order of tasks and the clock. */
void cns_simulate(void);

/* What the language calls is not here: the C of a program declares what it needs of that. */

_Noreturn void cns_overflow(void);
_Noreturn void cns_divided_by_zero(void);
_Noreturn void cns_too_deep(void);
_Noreturn void cns_not_an_int(void);
/* These get the number of a type, see `Whole` in `whole.rs`. */
_Noreturn void cns_does_not_fit(int64_t type);
_Noreturn void cns_is_none(int64_t type);
_Noreturn void cns_not_moved(int64_t by, int64_t type);
_Noreturn void cns_no_memory(void);
/* The same if the system has none. This always stops the program. */
_Noreturn void cns_no_memory_at_all(void);
_Noreturn void cns_no_position(int64_t at, int64_t size);
_Noreturn void cns_no_byte(int64_t at, int64_t size);
_Noreturn void cns_no_key(void);
_Noreturn void cns_not_true(const cns_text *condition);

void cns_print_int(int64_t value);
void cns_print_float(double value);
void cns_print_bool(bool value);
void cns_print_text(const cns_text *value);
cns_text *cns_format(const cns_part *parts, size_t count);
uint32_t cns_hash_text(const cns_text *text);

void cns_sort_ints(int64_t *items, size_t count);
void cns_sort_uints(uint64_t *items, size_t count);
void cns_sort_floats(double *items, size_t count);
void cns_sort_int8s(int8_t *items, size_t count);
void cns_sort_int16s(int16_t *items, size_t count);
void cns_sort_int32s(int32_t *items, size_t count);
void cns_sort_uint8s(uint8_t *items, size_t count);
void cns_sort_uint16s(uint16_t *items, size_t count);
void cns_sort_uint32s(uint32_t *items, size_t count);
void cns_sort_float32s(float *items, size_t count);
void cns_sort_decimals(int64_t (*items)[2], size_t count);
void cns_sort_texts(cns_text **items, size_t count);

/* Memory. The program says how much it may use. What counts is the size of all objects, with
   about as much for each as `malloc` needs itself.

   The tests define CNS_WATCH: then all objects are counted, what was freed is overwritten, and
   so is what comes after an object. So mistakes with memory show. */

enum { CNS_OBJECT = 16 };

/* How many bytes it can still use. If several threads run tasks, each takes a piece of that, see `cns.c`. */
extern size_t cns_left;
/* How many it is for this thread. */
size_t cns_unused(void);

#ifdef CNS_WATCH
extern int64_t cns_objects;
#endif

#if defined(CNS_WATCH) || !defined(CNS_ONE_TASK)
void *cns_allocate(size_t size);
void cns_free(void *object, size_t size);
void *cns_resize(void *object, size_t from, size_t to);
#else
/* Here, because each program without tasks can be a bit faster like that. */

static inline void cns_charge(size_t size) {
    if (cns_rare(size > cns_left)) cns_no_memory();
    cns_left -= size;
}

static inline void *cns_allocate(size_t size) {
    cns_charge(size + CNS_OBJECT);
    void *object = malloc(size);
    if (cns_rare(!object)) cns_no_memory_at_all();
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
    if (cns_rare(!larger)) cns_no_memory_at_all();
    return larger;
}
#endif

/* Counting references. As long as only one task has an object, `refs` is how many there are. Before
   another one gets it, it is marked, with all that is in it: from then on, `refs` is less than 0, and
   several tasks can count at the same moment. That takes much longer, so it is only done for these.

   What is in the source belongs to all tasks from the start, and is never freed or written.

   The C of a program without tasks defines CNS_ONE_TASK. Nothing is ever marked there, so it can count
   without looking. What is in the source has so many references that they never run out. */
#ifdef CNS_ONE_TASK
#define CNS_FIXED (INT64_C(1) << 62)
#define CNS_CONSTANT static
#define CNS_COUNT(refs) (*(refs))
#else
/* Far enough from the lowest one that 1 less still fits. */
#define CNS_FIXED (INT64_MIN / 2)
#define CNS_CONSTANT static const
/* Another task can change it at the same moment, but not from less than 0 to more or back. */
#define CNS_COUNT(refs) __atomic_load_n((refs), __ATOMIC_RELAXED)
#endif

static __attribute__((noinline, cold, unused)) void cns_count_up_marked(int64_t *refs) {
    if (__atomic_load_n(refs, __ATOMIC_RELAXED) != CNS_FIXED) __atomic_fetch_sub(refs, 1, __ATOMIC_RELAXED);
}

/* Gives whether that was the last one. Then all that the others did with the object has happened before
   this. */
static __attribute__((noinline, cold, unused)) bool cns_count_down_marked(int64_t *refs) {
    int64_t now = __atomic_load_n(refs, __ATOMIC_ACQUIRE);
    if (now == CNS_FIXED) return false;
    /* If this is the only one, nobody else can make another one now. */
    return now == -1 || __atomic_add_fetch(refs, 1, __ATOMIC_ACQ_REL) == 0;
}

/* These two calculate first, as the processor then knows the sign already. */

static inline void cns_count_up(int64_t *refs) {
#ifdef CNS_ONE_TASK
    ++*refs;
#else
    int64_t count = CNS_COUNT(refs) + 1;
    if (cns_rare(count <= 0))
        cns_count_up_marked(refs);
    else
        *refs = count;
#endif
}

/* Gives whether that was the last one. */
static inline bool cns_count_down(int64_t *refs) {
#ifdef CNS_ONE_TASK
    return --*refs == 0;
#else
    int64_t count = CNS_COUNT(refs) - 1;
    if (cns_rare(count <= 0)) return count == 0 || cns_count_down_marked(refs);
    *refs = count;
    return false;
#endif
}

/* Strings. */

static inline cns_text *cns_share_text(cns_text *text) {
    cns_count_up(&text->refs);
    return text;
}

static inline void cns_drop_text(cns_text *text) {
    if (text && cns_count_down(&text->refs)) cns_free(text, sizeof(cns_text) + text->size);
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

/* How much of that comes after the first field. */
enum { CNS_AFTER_REFS = sizeof(cns_list) - offsetof(cns_list, size) };

/* What is the same for all Lists or Maps of a type. */
typedef struct cns_kind {
    /* The size of an element. */
    size_t item;
    /* Count all objects in the elements up or down. Missing if there are none. */
    void (*share)(cns_list *);
    void (*drop)(cns_list *);
    /* Marks them, see `cns_mark`. Also missing if all that is in it is marked anyway. */
    void (*mark)(cns_list *);
    /* Whether there are other Lists or Maps in it. */
    bool nests;
    enum { CNS_LIST, CNS_MAP, CNS_TASK, CNS_CHANNEL, CNS_LINK, CNS_IN_GODOT } form;
} cns_kind;

/* Frees one that nothing refers to any more. */
void cns_free_list(cns_list *list);
/* A new List that says it has this many elements, which are still missing. */
cns_list *cns_list_for(const cns_kind *kind, int64_t size);

static inline void *cns_share(void *list) {
    cns_count_up(&((cns_list *)list)->refs);
    return list;
}

static inline void cns_drop(void *list) {
    if (list && cns_count_down(&((cns_list *)list)->refs)) cns_free_list(list);
}

/* To be called before another task gets an object, and before anything is put into a marked one. So
   all that is in a marked object is marked too. */
void cns_mark_list(cns_list *list);

static inline void cns_mark(void *list) {
    if (CNS_COUNT(&((cns_list *)list)->refs) > 0) cns_mark_list(list);
}

#ifdef CNS_WATCH
/* While somebody checks, it is only looked whether they are. */
void cns_check_marks(bool checks);
bool cns_checks_marks(void);
_Noreturn void cns_not_marked(void);
/* Looks whether an object is marked that has come from another task. */
#define CNS_CAME(mark)          \
    do {                        \
        cns_check_marks(true);  \
        mark;                   \
        cns_check_marks(false); \
    } while (0)
#else
#define cns_checks_marks() false
#define cns_not_marked()
#define CNS_CAME(mark)
#endif

static inline void cns_mark_text(cns_text *text) {
    if (CNS_COUNT(&text->refs) <= 0) return;
    if (cns_checks_marks()) cns_not_marked();
    text->refs = -text->refs;
}

/* For variables: what is in one is freed when it is no longer there, whatever the reason. Whoever
   takes it out has to put 0 there. */
#define CNS_HELD __attribute__((cleanup(cns_let_go)))
#define CNS_HELD_TEXT __attribute__((cleanup(cns_let_go_text)))

static inline __attribute__((always_inline)) void cns_let_go(void *variable) {
    cns_drop(*(void **)variable);
}

static inline __attribute__((always_inline)) void cns_let_go_text(cns_text **variable) {
    cns_drop_text(*variable);
}

/* The bytes of a List with memory for this many elements. */
static inline size_t cns_list_size(const cns_kind *kind, int64_t room) {
    size_t items;
    if (__builtin_mul_overflow((uint64_t)room, kind->item, &items) || items > PTRDIFF_MAX / 2)
        cns_no_memory();
    return sizeof(cns_list) + items;
}

/* These two are here although they are not short: if the C compiler sees that they leave other
   Lists alone, it can move reading them out of a loop. That makes some programs a third faster. */

/* A copy with memory for `room` elements, for whoever wants to change one that is shared. */
static __attribute__((noinline, unused)) cns_list *cns_copy(cns_list *list, int64_t room) {
    cns_list *copy = cns_allocate(cns_list_size(list->kind, room));
    /* All but how many have it, which others can change now. */
    memcpy(&copy->size, &list->size, CNS_AFTER_REFS + list->size * list->kind->item);
    copy->refs = 1;
    copy->room = room;
    if (copy->kind->share) copy->kind->share(copy);
    /* There were others, but if it is marked, they can be gone by now. */
    if (cns_count_down(&list->refs)) cns_free_list(list);
    return copy;
}

#ifdef CNS_ONE_TASK
/* Nothing is ever marked. */
static inline bool cns_is_alone(cns_list *list) {
    return false;
}
#else
/* How many changes of marked Lists and Maps there were. Only functions that never become a part of others
   may use this, as a task can go on in another thread. */
extern _Thread_local int64_t cns_marked_changes;

/* Whether nobody else has this List or Map, if `refs` is not 1.

   One that is marked could then count as before. But when it is sent again, somebody has to look at
   all that is in it. A large Map that goes through a Channel for each change must not cost that each
   time. So this only happens after as many changes as it has elements. */
static __attribute__((unused)) bool cns_is_alone(cns_list *list) {
    if (__atomic_load_n(&list->refs, __ATOMIC_ACQUIRE) != -1) return false;
    if (!list->kind->mark || ++cns_marked_changes > list->size) {
        list->refs = 1;
        cns_marked_changes = 0;
    }
    return true;
}
#endif

static __attribute__((noinline, unused)) cns_list *cns_own_far(cns_list *list) {
    return cns_is_alone(list) ? list : cns_copy(list, list->size);
}

/* Makes room for more elements, and a copy if it is shared. */
static __attribute__((noinline, unused)) cns_list *cns_grow(cns_list *list) {
    int64_t room = list->size < 2 ? 4 : 2 * list->size;
    if (CNS_COUNT(&list->refs) != 1 && !cns_is_alone(list)) return cns_copy(list, room);
    if (list->size < list->room) return list;
    list = cns_resize(list, cns_list_size(list->kind, list->room), cns_list_size(list->kind, room));
    list->room = room;
    return list;
}

/* Makes sure that nothing else refers to a List, before it changes. The place is only noted if
   there is something to do, as this is in the shortest loops. */
#define cns_own(list, place)                                       \
    do {                                                           \
        if (cns_rare(CNS_COUNT(&list->head.refs) != 1)) {          \
            frame.at = place;                                      \
            list = (void *)cns_own_far(&list->head);               \
        }                                                          \
    } while (0)

/* The same, with memory for one more element. */
#define cns_make_room(list, place)                                                               \
    do {                                                                                         \
        if (cns_rare(CNS_COUNT(&list->head.refs) != 1 || list->head.size == list->head.room)) { \
            frame.at = place;                                                                    \
            list = (void *)cns_grow(&list->head);                                                \
        }                                                                                        \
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

static inline cns_entry *cns_entry_at(const cns_map *map, int64_t at) {
    return (cns_entry *)((char *)(map + 1) + at * map->head.kind->item);
}

static inline uint32_t cns_hash_number(int64_t key) {
    unsigned __int128 all = (unsigned __int128)((uint64_t)key ^ cns_secret[0]) * cns_secret[1];
    return (uint32_t)(all >> 64) ^ (uint32_t)all;
}

/* The hash of a key that has one more value. */
static inline uint32_t cns_hash_both(uint32_t before, uint32_t next) {
    return cns_hash_number((int64_t)((uint64_t)before << 32 | next));
}

/* Returns the position of the entry with this hash for which `is_same` is true, or -1. That can use
   `at`, the position to look at. */
#define CNS_SEARCH(map, wanted, is_same)                                            \
    do {                                                                            \
        if (!(map)->index) {                                                        \
            for (int64_t at = 0; at < (map)->used; at++) {                          \
                const cns_entry *entry = cns_entry_at(map, at);                     \
                if (entry->hash == (wanted) && entry->there && (is_same)) return at; \
            }                                                                       \
            return -1;                                                              \
        }                                                                           \
        uint32_t mask = 2 * (map)->head.room - 1;                                   \
        for (uint32_t i = (wanted) & mask;; i = (i + 1) & mask) {                   \
            uint64_t found = (map)->index[i];                                       \
            if (!found) return -1;                                                  \
            if (found >> 32 != (wanted)) continue;                                  \
            int64_t at = (int64_t)(uint32_t)found - 1;                              \
            if (cns_entry_at(map, at)->there && (is_same)) return at;               \
        }                                                                           \
    } while (0)

/* The position of a key with this hash, or -1. */
int64_t cns_find_number(const cns_map *map, int64_t key, uint32_t hash);
int64_t cns_find_text(const cns_map *map, cns_text *key, uint32_t hash);
/* Adds an entry for a key that is not there yet. It gets the Map with memory for its values. */
cns_map *cns_add_entry(cns_map *map, cns_key key, uint32_t hash);
/* Makes a gap of an entry whose key and values are gone. */
cns_map *cns_remove_entry(cns_map *map, int64_t at);
/* A new Map with these entries, and memory for `room`. All positions stay the same. */
cns_map *cns_copy_map(cns_map *map, int64_t room);
/* A Map that nobody else has. */
cns_map *cns_own_map_far(cns_map *map);

#define cns_own_map(owned, place)                                          \
    do {                                                                   \
        if (cns_rare(CNS_COUNT(&owned->head.refs) != 1)) {                 \
            frame.at = place;                                              \
            owned = (void *)cns_own_map_far(&owned->map);                  \
        }                                                                  \
    } while (0)

/* What a program has of a database or a transaction, which is closed with it. An object that Godot counts is the same, and
   `id` is where it is. */
typedef struct {
    cns_list head;
    /* Without it, this does not lead anywhere. */
    bool is_open;
    uint64_t id;
} cns_link;

cns_link *cns_new_link(const cns_kind *kind, bool is_open, uint64_t id);
/* What closes them. Those programs that have databases set the first one, and programs for Godot the other one. */
extern void (*cns_close_link)(uint64_t id), (*cns_close_object)(uint64_t id);

/* Tasks. Each has a stack of its own, and they take turns, or run in several threads.

   A task can be stopped at each point where another one can have its turn. Then its functions
   return one after another, and each frees what it still holds, as always. So all functions here
   that give a bool say whether that is so, unless something else is written there. */

typedef struct cns_task cns_task;

/* What a program has of a task: a List that gets its only element when the task is done. That is
   what it gives. The task has a reference too, so it can write its results there without anybody else. */
typedef struct {
    cns_list head;
    /* Missing once it has ended. */
    cns_task *task;
} cns_handle;

/* A Channel. Its values are in a ring, so `head.size` counts them from `first` on, and `head.room` is
   how many places there are now. */
typedef struct {
    cns_list head;
    /* How many values it may have. */
    int64_t most;
    int64_t first;
    char *items;
    bool closed;
    /* Those that wait for it, in the order in which they came. If it is empty, they want to receive,
       and if it is full, to send. Otherwise there are none. */
    cns_task *waiting, *last_waiting;
} cns_channel;

/* With CNS_RETURNS, tasks have no stacks, as nobody can change to another one in a browser. If a task has to wait, its
   functions return as if it had been stopped, the innermost one first. But before that, each puts its variables away, and what
   that is starts with this. When the task goes on, they are called again, the outermost one first. Each takes its
   variables back and jumps to where it was. The innermost one repeats the call that had to wait. So these calls know
   themselves what they have done before. If the task was stopped meanwhile, they say so.

   Elsewhere, there is nothing of this in a program. */
typedef struct {
    /* As it was. While the task waits, the one above it is that of the function that comes next here. */
    cns_frame frame;
    /* Where the function goes on, and how many bytes there are of this and the variables. */
    uint32_t at, size;
} cns_saved;

/* A place for this many bytes, which is there until the next call. The function writes all of it but the size. */
void *cns_put_away(cns_here *me, size_t size);
/* What the function has put away, which is also there until the next call. After that of the innermost one, the task no longer
   comes back. */
const void *cns_take_back(cns_here *me, size_t size);
/* Lets the first task call this, and then all tasks go on until that one has ended. Gives -1 at that moment. If nobody can go
   on now and the program must not wait here, it gives after how many microseconds to call this again. */
int64_t cns_run_tasks(void (*first)(cns_task *));

struct cns_task {
    /* First, so that a pointer to it is one to the task. */
    cns_here here;
    /* Where it goes on, while it does not run. */
    void *stack;
    /* The thread that runs it, or whose stack this one uses at the moment. Missing while it waits. */
    struct cns_worker *worker;
    /* Who this is for `tasks.rs`. */
    struct {
        size_t index;
        uint64_t stamp;
    } id;
    /* Runs the function that was called with `spawn`. */
    void (*run)(cns_task *);
    void *args;
    /* Missing for the first task. */
    cns_handle *handle;
    /* Where it was started. */
    cns_frame origin;
    /* The channel that it waits for, what it wants to send or where it wants to have it, and whether
       somebody else has done that. */
    cns_channel *channel;
    void *value;
    bool is_done;
    /* The others that wait for the same channel, or the next one to stop. */
    cns_task *before, *after;
    /* Set if another thread stops this task while it runs. That one waits until the task is gone. */
    struct cns_worker *stopped_by;
    /* Whether nothing is left on its stack of what is not kept. */
    bool is_tidy;
    /* Whether only the first thread may run it, as it can get to C or raw memory. */
    bool stays;
#ifdef __SANITIZE_THREAD__
    void *fiber;
#endif
#ifdef CNS_RETURNS
    /* What its functions have put away, the innermost one first. */
    char *saved;
    size_t used, room;
    /* Whether it has waited for a channel, and where `value` is then. */
    bool has_waited;
    char *kept;
    size_t kept_room;
#endif
};

/* The first one, which runs `main`. */
extern cns_task cns_main;

/* Lets the others have their turns, before a step that needs this much. */
bool cns_end_turn(cns_here *me, int64_t needs);
/* Lets them have their turns after a function of the library has said that this task has to wait. */
bool cns_wait_outside(cns_here *me);

static inline bool cns_steps(cns_here *me, int64_t count) {
    me->turn -= count;
    return cns_rare(me->turn < 0) && cns_end_turn(me, count);
}

/* About how many comparisons it takes to sort this many. */
static inline int64_t cns_sorting(int64_t size) {
    return size > 0 ? size * (63 - __builtin_clzll(size)) : 0;
}

/* To be called at the start of a program with tasks. There may be this many besides the first one, with
   stacks of this size. `is_free` says whether several threads can run them. */
void cns_start_tasks(int64_t most, size_t stack, bool is_free);
/* The same for `main`: whether it can run in any of them, and not only in the first one. */
void cns_free_main(void);
/* What they need if the program calls functions of others in C, which do not look how much is left. */
enum { CNS_STACK = 1 << 20, CNS_STACK_FOR_C = 8 << 20 };
/* Then follows what the program uses of these. The rest does not have to be in it. */
void cns_use_network(void);
void cns_use_databases(void);
void cns_use_servers(void);
void cns_use_input(void);
/* Interrupts, in `cns_bare.c`. A program that watches itself never uses them. */
void cns_use_lines(void);
void cns_simulate_lines(void);
/* To be called at the end. It frees what may still arrive, and closes everything. */
void cns_end_tasks(void);
/* For tests: the same without a real network, databases, files or input, if the environment says so. */
void cns_simulate_network(void);
void cns_simulate_databases(void);
void cns_simulate_servers(void);
void cns_simulate_input(void);
void cns_simulate_files(void);

void cns_open_scope(cns_here *me);
void cns_open_limited(cns_here *me, int64_t limit);
/* Waits for the tasks in the scope. */
bool cns_join_scope(cns_here *me);
/* Stops them. */
void cns_cancel_scope(cns_here *me);
/* Makes a task that runs `run`, which finds `args` bytes at `task->args`. Gives 0 if the current task was
   stopped. Whoever calls this writes them there, and then lets the task begin. With `stays`, only the
   first thread runs it. */
cns_task *cns_spawn(cns_here *me, const cns_kind *kind, size_t args, void (*run)(cns_task *));
void cns_launch(cns_here *me, cns_task *task, bool stays);
/* Where a task writes its results. */
static inline void *cns_results(cns_task *task) {
    return task->handle + 1;
}
/* Waits until the task is done. Then its results are in the handle. */
bool cns_wait(cns_here *me, cns_handle *handle);
/* The same, but not longer than this. */
bool cns_wait_at_most(cns_here *me, cns_handle *handle, int64_t duration, bool *is_done);
void cns_cancel(cns_here *me, cns_handle *handle);
bool cns_sleep(cns_here *me, int64_t duration);

cns_channel *cns_new_channel(const cns_kind *kind, int64_t size);
/* These two give whether it happened. If not, there is nothing any more to receive, or this task was
   stopped. It can also be stopped after it happened. */
bool cns_send(cns_here *me, cns_channel *channel, void *value);
bool cns_receive(cns_here *me, cns_channel *channel, void *value);
bool cns_close(cns_here *me, cns_channel *channel);

static inline void *cns_channel_item(const cns_channel *channel, int64_t at) {
    int64_t place = channel->first + at;
    if (place >= channel->head.room) place -= channel->head.room;
    return channel->items + place * channel->head.kind->item;
}

/* Calls to functions of others in C, and back. */

/* What such a function is called there. Some systems put a `_` before it. */
#define CNS_IN_C_TEXT(what) #what
#define CNS_IN_C_QUOTED(what) CNS_IN_C_TEXT(what)
#define CNS_IN_C(name) CNS_IN_C_QUOTED(__USER_LABEL_PREFIX__) name

/* Whether the program is over, and a function of it only shows the error. */
extern bool cns_is_showing;

_Noreturn void cns_nothing_from_c(void);
_Noreturn void cns_zero_in_text(void);
_Noreturn void cns_waits_in_c(void);
_Noreturn void cns_other_thread(const char *function);
/* Copies a text, and replaces what is not UTF-8. */
cns_text *cns_text_from_c(const char *text);

#ifdef __wasm__

/* For functions in JavaScript. All numbers there are like a Float, so whole ones are only exact up to 2^53. */

_Noreturn void cns_not_exact_in_page(int64_t number, bool has_sign);
/* `type` is one of whole numbers, or less than 0 for an address. */
_Noreturn void cns_wrong_from_page(double number, int64_t type);

static inline double cns_int_for_page(int64_t number) {
    int64_t most = INT64_C(1) << 53;
    if (cns_rare(number > most || number < -most)) cns_not_exact_in_page(number, true);
    return (double)number;
}

static inline double cns_uint64_for_page(uint64_t number) {
    if (cns_rare(number > UINT64_C(1) << 53)) cns_not_exact_in_page((int64_t)number, false);
    return (double)number;
}

/* What is missing there comes as NaN. */
static inline double cns_from_page(double number, double least, double most, int64_t type) {
    bool fits = number >= least && number <= most && number == __builtin_trunc(number);
    if (cns_rare(!fits)) cns_wrong_from_page(number, type);
    return number;
}

static inline void *cns_address_from_page(double number) {
    return (void *)(uintptr_t)cns_from_page(number, 0, UINT32_MAX, -1);
}

/* These end the program with an error that the page has seen. */
void cns_had_too_many_calls(void);
void cns_had_an_error(const char *why);

#endif

/* On Android, C such as SDL calls Java for some things. Java compares where that call is with the stack of the thread, and refuses it
   if it is further down, as if there were no room left. The stack of a task can be there. So with CNS_JAVA, C runs on the stack of
   the thread, below that of `main`. Nobody else can be there: only the first thread runs tasks that can get to C, and none of them
   can wait in the middle of it. */
#if defined(__ANDROID__) && !defined(CNS_JAVA)
#define CNS_JAVA
#endif
#ifdef CNS_NO_TASKS
/* Everything is on that stack. */
#undef CNS_JAVA
#endif
void cns_call_for_java(cns_here *me, void (*call)(void *), void *values);

/* Where the stack of `main` ends. After that, there are CNS_STACK_FOR_C bytes for this. */
extern char *cns_end;

/* To be called first in each function that C can call. */
static inline void cns_called_back(cns_here *me, const char *function) {
    if (cns_rare(!me)) cns_other_thread(function);
    me->in_c++;
}

/* A String with a zero at its end, which is there until the call is over. */
typedef struct {
    char *text;
    char small[128];
} cns_for_c;

const char *cns_text_for_c(cns_for_c *to, const cns_text *text);
void *cns_memory_for_c(size_t size);

#define CNS_HELD_FOR_C __attribute__((cleanup(cns_let_go_for_c)))
#define CNS_HELD_MEMORY __attribute__((cleanup(cns_let_go_memory)))

static inline void cns_let_go_for_c(cns_for_c *made) {
    if (made->text != made->small) free(made->text);
}

static inline void cns_let_go_memory(char **memory) {
    free(*memory);
}

/* A number somewhere in memory. */
#define CNS_STORE(type, to, value)          \
    do {                                    \
        type stored = (type)(value);        \
        memcpy((to), &stored, sizeof stored); \
    } while (0)
#define CNS_LOAD(type, from)                    \
    ({                                          \
        type loaded;                            \
        memcpy(&loaded, (from), sizeof loaded); \
        loaded;                                 \
    })

/* Raw memory. An address is a number here, and never 0. Each number that the program reads or writes there is read or
   written once, in this order and in one piece, as there can be a device. */

_Noreturn void cns_no_address(bool is_zero);
_Noreturn void cns_no_count(int64_t count);

/* The same place can have a number of another size at another time. */
#define CNS_ANY(type) typedef volatile type __attribute__((may_alias)) cns_any_##type
CNS_ANY(int8_t);
CNS_ANY(uint8_t);
CNS_ANY(int16_t);
CNS_ANY(uint16_t);
CNS_ANY(int32_t);
CNS_ANY(uint32_t);
CNS_ANY(int64_t);
CNS_ANY(float);
CNS_ANY(double);
#define CNS_AT(type, address) (*(cns_any_##type *)(uintptr_t)(address))

/* The letters are those of `Number` in `number.rs`. The C compiler knows which one it is, so only that is left. */
static inline __attribute__((always_inline, unused)) int64_t cns_load_whole(int64_t at, int64_t form) {
    switch (form) {
    case 'b': return CNS_AT(int8_t, at);
    case 'B': return CNS_AT(uint8_t, at);
    case 'h': return CNS_AT(int16_t, at);
    case 'H': return CNS_AT(uint16_t, at);
    case 'i': return CNS_AT(int32_t, at);
    case 'I': return CNS_AT(uint32_t, at);
    default: return CNS_AT(int64_t, at);
    }
}

static inline __attribute__((always_inline, unused)) double cns_load_float(int64_t at, int64_t form) {
    return form == 'f' ? CNS_AT(float, at) : CNS_AT(double, at);
}

static inline __attribute__((always_inline, unused)) void cns_store_whole(int64_t at, int64_t form, int64_t value) {
    switch (form) {
    case 'b':
    case 'B': CNS_AT(uint8_t, at) = (uint8_t)value; break;
    case 'h':
    case 'H': CNS_AT(uint16_t, at) = (uint16_t)value; break;
    case 'i':
    case 'I': CNS_AT(uint32_t, at) = (uint32_t)value; break;
    default: CNS_AT(int64_t, at) = value;
    }
}

static inline __attribute__((always_inline, unused)) void cns_store_float(int64_t at, int64_t form, double value) {
    if (form == 'f')
        CNS_AT(float, at) = (float)value;
    else
        CNS_AT(double, at) = value;
}

/* The address that is `count` elements further. Gives false if there is none. */
static inline bool cns_moved(int64_t from, int64_t count, int64_t size, int64_t *to) {
    int64_t far;
    if (__builtin_mul_overflow(count, size, &far)) return false;
    uint64_t start = (uint64_t)from, end = start + (uint64_t)far;
    *to = (int64_t)end;
    return far < 0 ? end < start : end >= start;
}

/* Numbers. */

static inline int64_t cns_float_to_int(double value, bool *fits) {
    /* Both limits are exact powers of two, and NaN is not between them. */
    *fits = value >= -0x1p63 && value < 0x1p63;
    return *fits ? (int64_t)value : 0;
}

#endif
