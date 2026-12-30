/* What is there once in each native program: the memory of Strings, Lists, Maps and Channels. It is the
   same for all programs, so it does not have to be compiled for each of them. */

#include "cns.h"

const cns_frame *cns_top;
int cns_in_c;
bool cns_is_showing;
_Thread_local bool cns_is_here;
char *cns_limit;
uint64_t cns_secret[2];
int64_t cns_marked_changes;

#ifdef CNS_WATCH
int64_t cns_objects;
bool cns_must_be_marked;

_Noreturn void cns_not_marked(void) {
    fprintf(stderr, "an object that other tasks can have is not marked\n");
    abort();
}

typedef struct {
    size_t size;
    bool freed;
    _Alignas(max_align_t) unsigned char bytes[];
} cns_watched;

enum { CNS_AFTER = 64 };

void *cns_allocate(size_t size) {
    cns_charge(size + CNS_OBJECT);
    cns_watched *object = malloc(sizeof(cns_watched) + size + CNS_AFTER);
    if (!object) cns_no_memory_at_all();
    object->size = size;
    object->freed = false;
    cns_objects++;
    memset(object->bytes, 0xA5, size);
    memset(object->bytes + size, 0xFD, CNS_AFTER);
    return object->bytes;
}

void cns_free(void *bytes, size_t size) {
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
    cns_left += size + CNS_OBJECT;
    /* It is not given back, so that whoever still uses it finds this. The system takes large
       ones back at once, and then using them is an error of its own. */
    memset(object->bytes, 0xDD, size);
    if (size > 1 << 20) free(object);
}

void *cns_resize(void *bytes, size_t from, size_t to) {
    /* For a moment, both are there. That does not count, as it is not so in other programs. */
    size_t old = from + CNS_OBJECT;
    cns_needs(to - from);
    cns_left += old;
    void *larger = cns_allocate(to);
    cns_left -= old;
    memcpy(larger, bytes, from);
    cns_free(bytes, from);
    return larger;
}
#endif

/* The library makes Strings with this, and fills in the bytes. */
cns_text *cns_new_text(size_t size) {
    cns_text *text = cns_allocate(sizeof(cns_text) + size);
    text->refs = 1;
    text->size = (int64_t)size;
    text->length = -1;
    return text;
}

/* Lists. */

static void cns_free_map(cns_list *map);

static void cns_free_handle(cns_handle *handle) {
    /* The task goes on, but nobody can ask for its results. */
    if (handle->task) handle->task->handle = 0;
    cns_free(handle, sizeof(cns_handle) + handle->head.kind->item);
}

/* Set by those programs that have databases. */
void (*cns_close_link)(uint64_t id);

static void cns_free_link(cns_link *link) {
    if (link->is_open) cns_close_link(link->id);
    cns_free(link, sizeof(cns_link));
}

static void cns_free_channel(cns_channel *channel) {
    if (channel->items) cns_free(channel->items, channel->head.room * channel->head.kind->item);
    cns_free(channel, sizeof(cns_channel));
}

/* Frees the memory of a List or anything like it, but not what it refers to. */
static void cns_free_memory(cns_list *list) {
    switch (list->kind->form) {
    case CNS_LIST: return cns_free(list, cns_list_size(list->kind, list->room));
    case CNS_MAP: return cns_free_map(list);
    case CNS_TASK: return cns_free_handle((cns_handle *)list);
    case CNS_CHANNEL: return cns_free_channel((cns_channel *)list);
    case CNS_LINK: return cns_free_link((cns_link *)list);
    }
}

/* Neither this nor `cns_free_list` calls itself, as Lists can be nested deeper than the stack can go. */
void cns_mark_list(cns_list *list) {
    static cns_list **waiting;
    static size_t count, room;
    static bool busy;
    if (cns_must_be_marked) cns_not_marked();
    list->refs = -list->refs;
    if (!list->kind->mark) return;
    if (!list->kind->nests) return list->kind->mark(list);
    if (count == room) {
        room = room ? 2 * room : 64;
        waiting = realloc(waiting, room * sizeof *waiting);
        if (!waiting) cns_no_memory_at_all();
    }
    waiting[count++] = list;
    if (busy) return;
    busy = true;
    while (count) {
        list = waiting[--count];
        list->kind->mark(list);
    }
    busy = false;
}

void cns_free_list(cns_list *list) {
    static cns_list *waiting;
    static bool busy;
#ifdef CNS_WATCH
    if (list->refs < 0 && list->kind->mark) {
        cns_must_be_marked = true;
        list->kind->mark(list);
        cns_must_be_marked = false;
    }
#endif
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

cns_list *cns_list_for(const cns_kind *kind, int64_t size) {
    cns_list *list = cns_allocate(cns_list_size(kind, size));
    *list = (cns_list){.refs = 1, .size = size, .room = size, .kind = kind};
    return list;
}

/* Maps. */

enum { CNS_SMALL_MAP = 8 };

static inline size_t cns_map_size(const cns_kind *kind, int64_t room) {
    /* The positions in the index have 32 bits. That many need more than any computer has. */
    size_t items;
    if (room > INT32_MAX || __builtin_mul_overflow((size_t)room, kind->item, &items)) cns_no_memory();
    return sizeof(cns_map) + items;
}

static inline size_t cns_index_size(int64_t room) {
    return room > CNS_SMALL_MAP ? 2 * room * sizeof(uint64_t) : 0;
}

int64_t cns_find_number(const cns_map *map, int64_t key, uint32_t hash) {
    CNS_SEARCH(map, hash, cns_entry_at(map, at)->key.number == key);
}

int64_t cns_find_text(const cns_map *map, cns_text *key, uint32_t hash) {
    CNS_SEARCH(map, hash, cns_same_text(cns_entry_at(map, at)->key.text, key));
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

/* All that a Map with this many places takes up. */
static size_t cns_whole_map(const cns_kind *kind, int64_t room) {
    return cns_map_size(kind, room) + cns_index_size(room) + 2 * CNS_OBJECT;
}

cns_map *cns_copy_map(cns_map *map, int64_t room) {
    const cns_kind *kind = map->head.kind;
    cns_needs(cns_whole_map(kind, room));
    cns_map *copy = cns_allocate(cns_map_size(kind, room));
    memcpy(copy, map, sizeof(cns_map) + map->used * kind->item);
    copy->head.refs = 1;
    copy->head.room = room;
    cns_make_index(copy);
    if (kind->share) kind->share(&copy->head);
    cns_drop(map);
    return copy;
}

cns_map *cns_own_map_far(cns_map *map) {
    return cns_is_alone(&map->head) ? map : cns_copy_map(map, map->head.room);
}

/* Makes room for one more entry. */
static cns_map *cns_make_room_in_map(cns_map *map) {
    int64_t room = map->head.room;
    if (map->used == room) room = room ? 2 * room : 4;
    if (map->head.refs != 1 && !cns_is_alone(&map->head)) {
        map = cns_copy_map(map, room);
    } else if (room > map->head.room) {
        const cns_kind *kind = map->head.kind;
        cns_needs(cns_whole_map(kind, room));
        if (map->index) cns_free(map->index, cns_index_size(map->head.room));
        map->index = 0;
        map = cns_resize(map, cns_map_size(kind, map->head.room), cns_map_size(kind, room));
        map->head.room = room;
        cns_make_index(map);
    }
    return map;
}

cns_map *cns_add_entry(cns_map *map, cns_key key, uint32_t hash) {
    map = cns_make_room_in_map(map);
    int64_t at = map->used++;
    map->head.size++;
    if (map->index) cns_note_position(map, hash, at);
    *cns_entry_at(map, at) = (cns_entry){hash, true, key};
    return map;
}

/* Closing the gap at once would take long for a large Map. Waiting until half of it is gaps keeps
   the average cost of removing low. */
cns_map *cns_remove_entry(cns_map *map, int64_t at) {
    cns_entry_at(map, at)->there = false;
    map->head.size--;
    if (map->used <= 2 * map->head.size + 16) return map;
    const cns_kind *kind = map->head.kind;
    int64_t room = 4;
    while (room < map->head.size) room *= 2;
    /* Removing something should always work. */
    if (cns_whole_map(kind, room) > cns_left) return map;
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

/* For the library, which makes Lists, and Maps with Strings as their keys. */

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

/* Makes room for one more element or entry. The library does that before it has what it adds, which
   nobody would free if the program was stopped then. */
cns_list *cns_room_for_item(cns_list *list) {
    return list->size == list->room ? cns_grow(list) : list;
}

cns_map *cns_room_for_field(cns_map *map) {
    return cns_make_room_in_map(map);
}

cns_list *cns_add_item(cns_list *list, const void *item) {
    size_t size = list->kind->item;
    memcpy((char *)(list + 1) + list->size++ * size, item, size);
    return list;
}

cns_map *cns_add_field(cns_map *map, cns_text *key, uint32_t hash, const void *values) {
    map = cns_add_entry(map, (cns_key){.text = key}, hash);
    memcpy(cns_entry_at(map, map->used - 1) + 1, values, map->head.kind->item - sizeof(cns_entry));
    return map;
}

cns_link *cns_new_link(const cns_kind *kind, bool is_open, uint64_t id) {
    cns_link *link = cns_allocate(sizeof(cns_link));
    *link = (cns_link){.head = {.refs = 1, .kind = kind}, .is_open = is_open, .id = id};
    return link;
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

/* Raw memory. In front of what the program gets, there is how much it is. */

enum { CNS_BEFORE = 16 };

int64_t cns_allocate_raw(int64_t count, int64_t size) {
    size_t all;
    if (count < 0) cns_no_count(count);
    if (__builtin_mul_overflow((size_t)count, (size_t)size, &all) || all > PTRDIFF_MAX / 2) cns_no_memory();
    size_t *memory = cns_allocate(CNS_BEFORE + all);
    *memory = all;
    return (int64_t)(uintptr_t)memory + CNS_BEFORE;
}

void cns_free_raw(int64_t at) {
    size_t *memory = (size_t *)(uintptr_t)(at - CNS_BEFORE);
    cns_free(memory, CNS_BEFORE + *memory);
}

/* How many bytes these elements have, if there are addresses for all of them. */
static size_t cns_all_from(int64_t at, int64_t count, int64_t size) {
    int64_t end;
    if (!cns_moved(at, count, size, &end)) cns_no_address(false);
    return (size_t)(end - at);
}

void cns_copy_raw(int64_t from, int64_t to, int64_t count, int64_t size) {
    if (count < 0) cns_no_count(count);
    size_t all = cns_all_from(from, count, size);
    cns_all_from(to, count, size);
    memmove((void *)(uintptr_t)to, (void *)(uintptr_t)from, all);
}

void cns_repeat_raw(int64_t to, int64_t count, int64_t size) {
    if (count < 0) cns_no_count(count);
    size_t all = cns_all_from(to, count, size), done = size;
    char *start = (char *)(uintptr_t)to;
    if (all <= done) return;
    size_t same = 1;
    while (same < done && start[same] == start[0]) same++;
    if (same == done) {
        memset(start + done, start[0], all - done);
        return;
    }
    /* Twice as much each time, up to a part that stays in the fastest memory. */
    size_t most = size > 1 << 14 ? size : (1 << 14) / size * size;
    for (size_t next; done < all; done += next) {
        next = done < most ? done : most;
        if (next > all - done) next = all - done;
        memcpy(start + done, start, next);
    }
}

void cns_store_bytes(int64_t to, const cns_text *bytes) {
    memcpy((void *)(uintptr_t)to, bytes->bytes, bytes->size);
}

/* For functions of others in C. */

void *cns_memory_for_c(size_t size) {
    void *memory = malloc(size);
    if (!memory) cns_no_memory_at_all();
    return memory;
}

const char *cns_text_for_c(cns_for_c *to, const cns_text *text) {
    if (memchr(text->bytes, 0, text->size)) cns_zero_in_text();
    size_t size = text->size;
    to->text = size < sizeof to->small ? to->small : cns_memory_for_c(size + 1);
    memcpy(to->text, text->bytes, size);
    to->text[size] = 0;
    return to->text;
}
