/* What a program without a system has instead of one: the start of the processor, memory, time, the serial port, and
   those functions of C that the library calls. `cns_bare.ld` says where everything is.

   This is for processors by Intel and AMD with 64 bits, in a computer that is like a PC, such as QEMU. */

#include <errno.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <time.h>

#ifndef __x86_64__
#error "programs without a system can only be made for x86-64"
#endif

int main(void);

/* The library needs functions with these names, but C that belongs to the program can have others that are called the
   same, such as `read`. So the names of these are different for everybody else, which the linker does, see `hide` in
   `native.rs`. Those that every C compiler expects keep theirs, and the program can bring its own instead. */
#define CNS_HIDDEN(name) __wrap_##name
#define CNS_OF_C __attribute__((weak))

/* How much memory the objects of the program can still use, how much of its turn the current task has, and whether an
   error is being shown, see `cns.h`. */
extern size_t cns_left;
/* The current task lets the others go on at its next step. */
void cns_end_this_turn(void);
extern bool cns_is_showing;

/* The start. Whoever loads the program has read the numbers in front of this, and goes on here with 32 bits, see
   https://www.gnu.org/software/grub/manual/multiboot/. `%ebx` says where to find how much memory there is. This
   maps the first 4 GB to where they are, and changes to 64 bits. */

#define CNS_MAGIC "0x1BADB002"
/* That there should be a size of the memory, and that the addresses are here, not in the ELF file. */
#define CNS_FLAGS "0x00010002"

__asm__(".section .cns_boot, \"awx\"\n"
        ".code32\n"
        ".p2align 2\n"
        "1:  .long " CNS_MAGIC ", " CNS_FLAGS ", -(" CNS_MAGIC " + " CNS_FLAGS ")\n"
        "    .long 1b, cns_image, cns_image_filled, cns_image_end, cns_boot\n"
        ".globl cns_boot\n"
        "cns_boot:\n"
        "    cli\n"
        "    cld\n"
        "    movl $cns_boot_stack + 0x4000, %esp\n"
        "    movl %ebx, cns_found\n"
        /* Whether this processor has 64 bits. Older ones do not even have a way to ask. */
        "    movl $0x80000000, %eax\n"
        "    cpuid\n"
        "    cmpl $0x80000001, %eax\n"
        "    jb 5f\n"
        "    movl $0x80000001, %eax\n"
        "    cpuid\n"
        "    btl $29, %edx\n"
        "    jnc 5f\n"
        /* 4 tables with 512 pages of 2 MB each. */
        "    movl $cns_low_tables, %edi\n"
        "    movl $0x83, %eax\n"
        "2:  movl %eax, (%edi)\n"
        "    movl $0, 4(%edi)\n"
        "    addl $8, %edi\n"
        "    addl $0x200000, %eax\n"
        "    jnc 2b\n"
        "    movl $cns_low_tables + 3, %eax\n"
        "    movl $cns_third_table, %edi\n"
        "    movl $4, %ecx\n"
        "3:  movl %eax, (%edi)\n"
        "    addl $8, %edi\n"
        "    addl $0x1000, %eax\n"
        "    loop 3b\n"
        "    movl $cns_third_table + 3, cns_tables\n"
        "    movl $cns_tables, %eax\n"
        "    movl %eax, %cr3\n"
        /* Large addresses, and the registers for Floats, which all C with 64 bits uses. */
        "    movl $0x620, %eax\n"
        "    movl %eax, %cr4\n"
        "    movl $0xC0000080, %ecx\n"
        "    rdmsr\n"
        "    orl $0x100, %eax\n"
        "    wrmsr\n"
        "    movl %cr0, %eax\n"
        "    andl $~0x6000000C, %eax\n"
        "    orl $0x80010022, %eax\n"
        "    movl %eax, %cr0\n"
        "    lgdt 4f\n"
        "    ljmp $8, $6f\n"
        ".p2align 3\n"
        "4:  .word 39\n"
        "    .long cns_segments, 0\n"
        /* Then all that it can do is to say so, on a screen with text. */
        "5:  movl $0x4F364F, 0xB8000\n"
        "    movl $0x4F344F36, 0xB8000\n"
        "    hlt\n"
        "    jmp 5b\n"
        ".code64\n"
        "6:  movl $16, %eax\n"
        "    movl %eax, %ds\n"
        "    movl %eax, %es\n"
        "    movl %eax, %ss\n"
        "    xorl %eax, %eax\n"
        "    movl %eax, %fs\n"
        "    movl %eax, %gs\n"
        "    movl $cns_boot_stack + 0x4000, %esp\n"
        "    xorl %ebp, %ebp\n"
        "    call cns_set_up\n"
        ".text\n");

#define CNS_TABLE __attribute__((aligned(4096)))

__attribute__((used)) static char cns_boot_stack[0x4000] __attribute__((aligned(16)));
__attribute__((used)) uint64_t cns_tables[512] CNS_TABLE, cns_third_table[512] CNS_TABLE;
__attribute__((used)) uint64_t cns_low_tables[2048] CNS_TABLE;
__attribute__((used)) uint32_t cns_found;
/* Nothing, code, data, and then what the processor needs to know for interrupts. */
__attribute__((used)) uint64_t cns_segments[5] = {0, 0x00AF9A000000FFFF, 0x00CF92000000FFFF};

extern char cns_image_end[], cns_thread_start[], cns_thread_filled[], cns_thread_size[];

/* Ports. */

static inline void cns_out(uint16_t port, uint8_t value) {
    __asm__ volatile("outb %0, %1" : : "a"(value), "Nd"(port));
}

static inline uint8_t cns_in(uint16_t port) {
    uint8_t value;
    __asm__ volatile("inb %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

/* The serial port, with 115200 bits a second. */

enum { CNS_SERIAL = 0x3F8 };

static void cns_start_serial(void) {
    static const uint8_t steps[][2] = {{1, 0}, {3, 0x80}, {0, 1}, {1, 0}, {3, 3}, {2, 7}, {4, 11}};
    for (size_t i = 0; i < sizeof(steps) / 2; i++) cns_out(CNS_SERIAL + steps[i][0], steps[i][1]);
}

static void cns_say(const char *text, size_t size) {
    for (size_t i = 0; i < size; i++) {
        /* A computer without this port gives only ones. */
        while (!(cns_in(CNS_SERIAL + 5) & 0x20)) __builtin_ia32_pause();
        cns_out(CNS_SERIAL, text[i]);
    }
}

static void cns_say_line(const char *text) {
    cns_say(text, strlen(text));
    cns_say("\n", 1);
}

/* The end. There is nobody who could start another program. But QEMU can end itself, if it was started like
   `cns run --native` does it. Its own exit code then is twice what it gets, and 1. As it has 8 bits, and is also 1 if
   something is wrong with QEMU, this gives 127 instead of 0, and nothing larger than 126 otherwise. */

static bool cns_is_in_qemu(void) {
    __asm__ volatile("outw %0, %1" : : "a"((uint16_t)0), "Nd"((uint16_t)0x510));
    const char *name = "QEMU";
    while (*name)
        if (cns_in(0x511) != *name++) return false;
    return true;
}

_Noreturn void CNS_HIDDEN(_exit)(int code) {
    if (cns_is_in_qemu()) cns_out(0xF4, !code ? 127 : code < 0 || code > 126 ? 126 : code);
    while (true) __asm__ volatile("cli\n hlt");
}

CNS_OF_C _Noreturn void exit(int code) {
    CNS_HIDDEN(_exit)(code);
}

CNS_OF_C _Noreturn void abort(void) {
    CNS_HIDDEN(_exit)(3);
}

/* Memory. It is in one piece behind the program, as large as `common.toml` says, and `cns_left` starts with that. All
   of it is used in pages. Each has its real address in the first 4 GB, and most get another one, so that
   those of a large block or of a stack do not have to be next to each other. */

enum {
    CNS_PAGE = 4096,
    /* What only the report of an error can use. */
    CNS_KEPT_BACK = 64
};

/* Those that were never used, and then those that were. The first word of each is where the next one is. */
static char *cns_new_pages;
static void *cns_old_pages;
static size_t cns_page_count;

static void *cns_take_page(void) {
    /* The next object stops the program. What others free by then can be used again. */
    if (cns_page_count <= CNS_KEPT_BACK && !cns_is_showing) cns_left = 0;
    if (!cns_page_count) return 0;
    cns_page_count--;
    void *page = cns_old_pages;
    if (page) {
        cns_old_pages = *(void **)page;
        return page;
    }
    page = cns_new_pages;
    cns_new_pages += CNS_PAGE;
    return page;
}

static void cns_give_page(void *page) {
    *(void **)page = cns_old_pages;
    cns_old_pages = page;
    cns_page_count++;
}

static inline void *cns_page_in(uint64_t entry) {
    return (void *)(entry & 0xFFFFFF000);
}

/* Where the table says which page has this address. With `makes`, that can use up pages. Gives 0 if there is none. */
static uint64_t *cns_entry_of(uint64_t address, bool makes) {
    uint64_t *table = cns_tables;
    for (int shift = 39; shift > 12; shift -= 9) {
        uint64_t *entry = &table[address >> shift & 511];
        if (!*entry) {
            void *made = makes ? cns_take_page() : 0;
            if (!made) return 0;
            *entry = (uint64_t)memset(made, 0, CNS_PAGE) | 3;
        }
        table = cns_page_in(*entry);
    }
    return &table[address >> 12 & 511];
}

static bool cns_add_page(uint64_t address) {
    uint64_t *entry = cns_entry_of(address, true);
    void *page = entry ? cns_take_page() : 0;
    if (page) *entry = (uint64_t)page | 3;
    return page;
}

/* Gives 0 if there is none. */
static void *cns_remove_page(uint64_t address) {
    uint64_t *entry = cns_entry_of(address, false);
    if (!entry || !*entry) return 0;
    void *page = cns_page_in(*entry);
    *entry = 0;
    __asm__ volatile("invlpg (%0)" : : "r"(address) : "memory");
    return page;
}

bool cns_has_page(uint64_t address) {
    uint64_t *entry = cns_entry_of(address, false);
    return entry && *entry;
}

/* Addresses that get a page when somebody first uses them, with zeros. The first part is for the numbers of blocks
   that are free, see below. */
static const uint64_t CNS_FREE_BLOCKS = 0x600000000000, CNS_STACKS_AT = 0x700000000000;
static uint64_t cns_stacks_end = 0x700000000000;

static bool cns_is_lazy(uint64_t address) {
    return address >= CNS_FREE_BLOCKS && address < cns_stacks_end;
}

static void *cns_take_addresses(size_t size) {
    void *found = (void *)cns_stacks_end;
    cns_stacks_end += (size + CNS_PAGE - 1) & -(uint64_t)CNS_PAGE;
    return found;
}

/* The tasks use these for their stacks. */

char *cns_take_stacks(size_t size) {
    return cns_take_addresses(size);
}

void cns_give_back_pages(char *at, size_t size) {
    uint64_t end = (uint64_t)at + size;
    for (uint64_t page = (uint64_t)at; page < end; page += CNS_PAGE) {
        void *removed = cns_remove_page(page);
        if (removed) cns_give_page(removed);
    }
}

/* Small blocks. A page has only blocks of the same size, and starts with this. */

typedef struct cns_slab {
    struct cns_slab *next, *before;
    /* The blocks that were given back. The first word of each is where the next one is. */
    void *free;
    /* How many are in use, and where in the page the first one is that was never used. */
    uint16_t used, fresh;
    uint32_t form;
} cns_slab;

enum { CNS_FORMS = 22, CNS_IN_FRONT = 64 };

static const uint16_t cns_sizes[CNS_FORMS] = {16,  32,  48,  64,  80,  96,  112, 128, 160,  192,  224,
                                              256, 320, 384, 448, 496, 576, 672, 800, 1008, 1344, 2016};
/* Which of them is for a size, by how many times 16 bytes it needs. */
static uint8_t cns_form_for[2016 / 16 + 1];
/* The pages with room for more. */
static cns_slab *cns_slabs[CNS_FORMS];

static void cns_leave_slabs(cns_slab *slab) {
    *(slab->before ? &slab->before->next : &cns_slabs[slab->form]) = slab->next;
    if (slab->next) slab->next->before = slab->before;
}

static void cns_join_slabs(cns_slab *slab) {
    slab->before = 0;
    slab->next = cns_slabs[slab->form];
    if (slab->next) slab->next->before = slab;
    cns_slabs[slab->form] = slab;
}

static inline bool cns_is_full(const cns_slab *slab) {
    return !slab->free && slab->fresh + cns_sizes[slab->form] > CNS_PAGE;
}

static inline cns_slab *cns_slab_of(const void *block) {
    return (cns_slab *)((uint64_t)block & -(uint64_t)CNS_PAGE);
}

static void *cns_take_small(size_t size) {
    uint32_t form = cns_form_for[(size + 15) / 16];
    cns_slab *slab = cns_slabs[form];
    if (!slab) {
        slab = cns_take_page();
        if (!slab) return 0;
        *slab = (cns_slab){.fresh = CNS_IN_FRONT, .form = form};
        cns_slabs[form] = slab;
    }
    void *block = slab->free;
    if (block) {
        slab->free = *(void **)block;
    } else {
        block = (char *)slab + slab->fresh;
        slab->fresh += cns_sizes[form];
    }
    slab->used++;
    if (cns_is_full(slab)) cns_leave_slabs(slab);
    return block;
}

static void cns_give_small(void *block) {
    cns_slab *slab = cns_slab_of(block);
    if (cns_is_full(slab)) cns_join_slabs(slab);
    *(void **)block = slab->free;
    slab->free = block;
    /* If it is the only one with room, the next block can come from it. */
    if (--slab->used || (!slab->next && !slab->before)) return;
    cns_leave_slabs(slab);
    cns_give_page(slab);
}

/* Large blocks have pages of their own. Their addresses are in one of 21 areas: in the first there is place for one
   page each, in the next for two, then for four, and so on. So a block can become larger where it is. */

static const uint64_t CNS_LARGE = 0x100000000000;
enum { CNS_AREA = 40, CNS_AREAS = 21 };

static uint32_t cns_blocks[CNS_AREAS], cns_free_blocks[CNS_AREAS];

static inline uint32_t *cns_free_blocks_in(int area) {
    return (uint32_t *)(CNS_FREE_BLOCKS + ((uint64_t)area << 32));
}

static inline bool cns_is_large(const void *block) {
    return (uint64_t)block >= CNS_LARGE;
}

static inline int cns_area_of(const void *block) {
    return ((uint64_t)block - CNS_LARGE) >> CNS_AREA;
}

static uint64_t cns_take_place(size_t pages) {
    int area = pages < 2 ? 0 : 64 - __builtin_clzl(pages - 1);
    if (area >= CNS_AREAS) return 0;
    uint32_t number = cns_free_blocks[area] ? cns_free_blocks_in(area)[--cns_free_blocks[area]] : cns_blocks[area]++;
    return CNS_LARGE + ((uint64_t)area << CNS_AREA) + ((uint64_t)number << (area + 12));
}

static void cns_give_place(void *block) {
    int area = cns_area_of(block);
    uint64_t at = (uint64_t)block - CNS_LARGE - ((uint64_t)area << CNS_AREA);
    cns_free_blocks_in(area)[cns_free_blocks[area]++] = at >> (area + 12);
}

static size_t cns_pages_for(size_t size) {
    return size / CNS_PAGE + (size % CNS_PAGE != 0);
}

/* How many pages a block has. */
static size_t cns_pages_of(const void *block) {
    size_t most = (size_t)1 << cns_area_of(block), count = 0;
    while (count < most && cns_has_page((uint64_t)block + count * CNS_PAGE)) count++;
    return count;
}

static void cns_shrink(void *block, size_t from, size_t to) {
    while (from > to) cns_give_page(cns_remove_page((uint64_t)block + --from * CNS_PAGE));
}

/* Leaves it as it was if there are not enough. */
static bool cns_grow(void *block, size_t from, size_t to) {
    if (to - from > cns_page_count) return false;
    for (size_t count = from; count < to; count++) {
        if (!cns_add_page((uint64_t)block + count * CNS_PAGE)) {
            cns_shrink(block, count, from);
            return false;
        }
    }
    return true;
}

static void *cns_take_large(size_t size) {
    size_t pages = cns_pages_for(size);
    /* The size can be anything, and nothing should be done for one that is not possible. */
    if (pages > cns_page_count) return 0;
    void *block = (void *)cns_take_place(pages);
    if (block && !cns_grow(block, 0, pages)) {
        cns_give_place(block);
        return 0;
    }
    return block;
}

static void cns_give_large(void *block) {
    cns_shrink(block, cns_pages_of(block), 0);
    cns_give_place(block);
}

/* The pages stay as they are, and only get other addresses if they have to. */
static void *cns_resize_large(void *block, size_t size) {
    size_t from = cns_pages_of(block), to = cns_pages_for(size);
    if (to <= (size_t)1 << cns_area_of(block)) {
        if (to < from) cns_shrink(block, from, to);
        return to <= from || cns_grow(block, from, to) ? block : 0;
    }
    if (to - from > cns_page_count) return 0;
    char *larger = (char *)cns_take_place(to);
    if (!larger) return 0;
    for (size_t i = 0; i < from; i++) {
        uint64_t *entry = cns_entry_of((uint64_t)larger + i * CNS_PAGE, true);
        if (!entry) {
            while (i--) {
                uint64_t *back = cns_entry_of((uint64_t)block + i * CNS_PAGE, false);
                *back = (uint64_t)cns_remove_page((uint64_t)larger + i * CNS_PAGE) | 3;
            }
            cns_give_place(larger);
            return 0;
        }
        *entry = (uint64_t)cns_remove_page((uint64_t)block + i * CNS_PAGE) | 3;
    }
    /* Now it is there, whatever happens. */
    cns_give_place(block);
    if (cns_grow(larger, from, to)) return larger;
    abort();
}

/* The functions of C for this. Like others, they leave it to the caller to say what is missing. */

enum { CNS_SMALL = 2016 };

CNS_OF_C void *malloc(size_t size) {
    return size <= CNS_SMALL ? cns_take_small(size ? size : 1) : cns_take_large(size);
}

CNS_OF_C void free(void *block) {
    if (!block) return;
    cns_is_large(block) ? cns_give_large(block) : cns_give_small(block);
}

CNS_OF_C void *calloc(size_t count, size_t size) {
    size_t all;
    if (__builtin_mul_overflow(count, size, &all)) return 0;
    void *block = malloc(all);
    return block ? memset(block, 0, all) : 0;
}

CNS_OF_C void *realloc(void *block, size_t size) {
    if (!block) return malloc(size);
    if (cns_is_large(block) && size > CNS_SMALL) return cns_resize_large(block, size);
    size_t had = cns_is_large(block) ? size : cns_sizes[cns_slab_of(block)->form];
    if (!cns_is_large(block) && size <= had && size >= had / 2) return block;
    void *other = malloc(size);
    if (!other) return 0;
    memcpy(other, block, size < had ? size : had);
    free(block);
    return other;
}

CNS_OF_C int posix_memalign(void **block, size_t align, size_t size) {
    /* All blocks start at a multiple of 16, and large ones at a page. */
    *block = align <= 16 ? malloc(size) : align <= CNS_PAGE ? cns_take_large(size ? size : 1) : 0;
    return *block ? 0 : ENOMEM;
}

/* The bytes of a block. The compiler calls these too, so they must not become calls of themselves. */

typedef long long cns_sixteen __attribute__((vector_size(16), aligned(1), may_alias));
typedef uint64_t cns_eight __attribute__((aligned(1), may_alias));
typedef uint32_t cns_four __attribute__((aligned(1), may_alias));

/* For up to 16 bytes. All are read before any is written. */
static inline void cns_copy_few(char *to, const char *from, size_t size) {
    if (size >= 8) {
        uint64_t first = *(cns_eight *)from, last = *(cns_eight *)(from + size - 8);
        *(cns_eight *)to = first;
        *(cns_eight *)(to + size - 8) = last;
    } else if (size >= 4) {
        uint32_t first = *(cns_four *)from, last = *(cns_four *)(from + size - 4);
        *(cns_four *)to = first;
        *(cns_four *)(to + size - 4) = last;
    } else if (size) {
        char first = from[0], middle = from[size / 2], last = from[size - 1];
        to[0] = first;
        to[size / 2] = middle;
        to[size - 1] = last;
    }
}

CNS_OF_C void *memmove(void *to, const void *from, size_t size) {
    char *into = to;
    const char *of = from;
    if (size <= 16) {
        cns_copy_few(into, of, size);
        return to;
    }
    cns_sixteen first = *(cns_sixteen *)of, last = *(cns_sixteen *)(of + size - 16);
    if ((uint64_t)into - (uint64_t)of >= size) {
        /* What is written was already read. */
        if (size >= 1024 && (uint64_t)of - (uint64_t)into >= 64) {
            __asm__ volatile("rep movsb" : "+D"(into), "+S"(of), "+c"(size) : : "memory");
            return to;
        }
        for (size_t i = 16; i < size - 16; i += 16) {
            cns_sixteen next = *(cns_sixteen *)(of + i);
            *(cns_sixteen *)(into + i) = next;
        }
    } else {
        for (size_t i = size - 16; i > 16; i -= 16) {
            cns_sixteen next = *(cns_sixteen *)(of + i - 16);
            *(cns_sixteen *)(into + i - 16) = next;
        }
    }
    *(cns_sixteen *)into = first;
    *(cns_sixteen *)((char *)to + size - 16) = last;
    return to;
}

CNS_OF_C void *memcpy(void *restrict to, const void *restrict from, size_t size) {
    return memmove(to, from, size);
}

CNS_OF_C void *memset(void *to, int value, size_t size) {
    char *into = to;
    uint64_t eight = (uint8_t)value * 0x0101010101010101;
    if (size < 16) {
        cns_copy_few(into, (char *)&(uint64_t[2]){eight, eight}, size);
        return to;
    }
    if (size >= 1024) {
        __asm__ volatile("rep stosb" : "+D"(into), "+c"(size) : "a"(value) : "memory");
        return to;
    }
    cns_sixteen all = {(long long)eight, (long long)eight};
    for (size_t i = 0; i < size - 16; i += 16) *(cns_sixteen *)(into + i) = all;
    *(cns_sixteen *)(into + size - 16) = all;
    return to;
}

CNS_OF_C int memcmp(const void *a, const void *b, size_t size) {
    const uint8_t *left = a, *right = b;
    size_t i = 0;
    while (i + 8 <= size && *(cns_eight *)(left + i) == *(cns_eight *)(right + i)) i += 8;
    for (; i < size; i++)
        if (left[i] != right[i]) return left[i] - right[i];
    return 0;
}

CNS_OF_C int bcmp(const void *a, const void *b, size_t size) {
    return memcmp(a, b, size);
}

CNS_OF_C void *memchr(const void *in, int value, size_t size) {
    const uint8_t *bytes = in;
    for (size_t i = 0; i < size; i++)
        if (bytes[i] == (uint8_t)value) return (void *)(bytes + i);
    return 0;
}

CNS_OF_C size_t strlen(const char *text) {
    size_t size = 0;
    while (text[size]) size++;
    return size;
}

/* Time. The processor counts its own steps, and another part of the computer says once how many there are in a
   second. That one also wakes the processor when somebody has waited long enough. */

enum { CNS_TIMER = 1193182 };

/* What it showed at the start, how many nanoseconds there are in 2^32 steps, and when the program started, in
   nanoseconds since the start of 1970. */
static uint64_t cns_first_step, cns_step_length;
static int64_t cns_started;

static inline uint64_t cns_step_now(void) {
    return __builtin_ia32_rdtsc();
}

/* In nanoseconds since the start. */
static uint64_t cns_now(void) {
    return (unsigned __int128)(cns_step_now() - cns_first_step) * cns_step_length >> 32;
}

/* Counts how many steps there are in 1/100 s. */
static uint64_t cns_count_steps(void) {
    enum { COUNT = CNS_TIMER / 100 };
    cns_out(0x61, (cns_in(0x61) & ~2) | 1);
    cns_out(0x43, 0xB0);
    cns_out(0x42, COUNT & 255);
    uint64_t start = cns_step_now();
    cns_out(0x42, COUNT >> 8);
    while (!(cns_in(0x61) & 0x20)) {}
    return cns_step_now() - start;
}

static int cns_read_clock(int at) {
    cns_out(0x70, 0x80 | at);
    return cns_in(0x71);
}

/* What the clock of the computer shows, in seconds since the start of 1970. It has no fractions, and is expected to be
   in UTC. */
static int64_t cns_read_date(void) {
    static const uint8_t places[] = {0, 2, 4, 7, 8, 9};
    int read[6], again[6];
    do {
        while (cns_read_clock(10) & 0x80) {}
        for (int i = 0; i < 6; i++) read[i] = cns_read_clock(places[i]);
        while (cns_read_clock(10) & 0x80) {}
        for (int i = 0; i < 6; i++) again[i] = cns_read_clock(places[i]);
    } while (memcmp(read, again, sizeof(read)));
    int form = cns_read_clock(11);
    bool is_afternoon = !(form & 2) && read[2] & 0x80;
    read[2] &= 0x7F;
    if (!(form & 4))
        for (int i = 0; i < 6; i++) read[i] = read[i] / 16 * 10 + read[i] % 16;
    if (!(form & 2)) read[2] = read[2] % 12 + (is_afternoon ? 12 : 0);
    /* Days since 1970-01-01, by counting years from March on. */
    int64_t year = 2000 + read[5] - (read[4] <= 2), month = (read[4] + 9) % 12;
    int64_t days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + read[3] - 1 - 719468;
    return ((days * 24 + read[2]) * 60 + read[1]) * 60 + read[0];
}

static void cns_start_time(void) {
    uint64_t least = cns_count_steps();
    for (int i = 0; i < 2; i++) {
        /* If the computer did something else meanwhile, there were more. */
        uint64_t count = cns_count_steps();
        if (count < least) least = count;
    }
    cns_step_length = ((uint64_t)10000000 << 32) / least;
    cns_first_step = cns_step_now();
    cns_started = cns_read_date() * 1000000000;
}

int CNS_HIDDEN(clock_gettime)(clockid_t clock, struct timespec *time) {
    int64_t now = cns_now() + (clock == CLOCK_REALTIME ? cns_started : 0);
    *time = (struct timespec){.tv_sec = now / 1000000000, .tv_nsec = now % 1000000000};
    return 0;
}

/* Whether a device has sent something since `cns_rest_for` last looked. */
static volatile bool cns_has_news;

/* Lets the processor rest until then, or until there is an interrupt. If `for_news` is true, not if there was one that
   nobody has looked at. */
static void cns_rest(uint64_t until, bool for_news) {
    __asm__ volatile("cli");
    uint64_t now = cns_now();
    bool is_there = for_news && cns_has_news;
    if (for_news) cns_has_news = false;
    if (now < until && !is_there) {
        /* It cannot wait longer than 55 ms. */
        uint64_t left = until - now, count = 65535;
        if (left < 50000000) count = left * CNS_TIMER / 1000000000 + 1;
        cns_out(0x43, 0x30);
        cns_out(0x40, count & 255);
        cns_out(0x40, count >> 8);
        /* An interrupt cannot come between the two. */
        __asm__ volatile("sti\n hlt");
    }
    __asm__ volatile("sti");
}

int CNS_HIDDEN(clock_nanosleep)(clockid_t clock, int flags, const struct timespec *time, struct timespec *left) {
    uint64_t until = time->tv_sec * 1000000000 + time->tv_nsec;
    if (!(flags & 1)) until += cns_now();
    while (cns_now() < until) cns_rest(until, false);
    return 0;
}

/* Random numbers. The processor may have some. Otherwise what differs is when the program started. */
static uint64_t cns_random(void) {
    static uint64_t state;
    static int has_some = -1;
    if (has_some < 0) {
        uint32_t a = 1, b, c = 0, d;
        __asm__ volatile("cpuid" : "+a"(a), "=b"(b), "+c"(c), "=d"(d));
        has_some = c >> 30 & 1;
    }
    uint64_t found = 0;
    if (has_some) {
        uint8_t is_there = 0;
        for (int i = 0; i < 10 && !is_there; i++)
            __asm__ volatile("rdrand %0\n setc %1" : "=r"(found), "=qm"(is_there) : : "cc");
    }
    state = (state ^ found ^ cns_step_now() ^ cns_started) + 0x9E3779B97F4A7C15;
    uint64_t mixed = (state ^ state >> 30) * 0xBF58476D1CE4E5B9;
    mixed = (mixed ^ mixed >> 27) * 0x94D049BB133111EB;
    return mixed ^ mixed >> 31;
}

/* Interrupts, and errors that the processor finds. Each has a stack of its own, as functions use what is below
   theirs without saying so. */

typedef struct {
    uint64_t r11, r10, r9, r8, rdi, rsi, rdx, rcx, rax;
    uint64_t number, error, at, code, flags, stack, data;
} cns_interruption;

__asm__(".text\n"
        ".p2align 4\n"
        "cns_vectors:\n"
        ".set number, 0\n"
        ".rept 48\n"
        ".p2align 4\n"
        /* For these, the processor adds a number of its own. */
        ".if !((0x60227D00 >> number) & 1)\n"
        "    pushq $0\n"
        ".endif\n"
        "    pushq $number\n"
        "    jmp cns_interrupted\n"
        ".set number, number + 1\n"
        ".endr\n"
        ".p2align 4\n"
        "cns_interrupted:\n"
        "    pushq %rax\n"
        "    pushq %rcx\n"
        "    pushq %rdx\n"
        "    pushq %rsi\n"
        "    pushq %rdi\n"
        "    pushq %r8\n"
        "    pushq %r9\n"
        "    pushq %r10\n"
        "    pushq %r11\n"
        "    movq %rsp, %rdi\n"
        "    subq $512, %rsp\n"
        "    fxsave64 (%rsp)\n"
        "    cld\n"
        "    call cns_interrupt\n"
        "    fxrstor64 (%rsp)\n"
        "    addq $512, %rsp\n"
        "    popq %r11\n"
        "    popq %r10\n"
        "    popq %r9\n"
        "    popq %r8\n"
        "    popq %rdi\n"
        "    popq %rsi\n"
        "    popq %rdx\n"
        "    popq %rcx\n"
        "    popq %rax\n"
        "    addq $16, %rsp\n"
        "    iretq\n");

extern char cns_vectors[];

enum { CNS_ERROR_STACK = 128 << 10 };

static char cns_interrupt_stack[8 << 10] __attribute__((aligned(16)));
static char cns_error_stacks[2][CNS_ERROR_STACK] __attribute__((aligned(16)));

static struct {
    uint32_t nothing;
    uint64_t stacks[3], none;
    /* From 1 on. */
    uint64_t others[7], none_again;
    uint16_t none_at_all, ports;
} __attribute__((packed)) cns_state = {.ports = 104};

static struct {
    uint16_t low, code, stack_and_kind, middle;
    uint32_t high, none;
} cns_handlers[48] __attribute__((aligned(16)));

typedef struct {
    uint16_t size;
    uint64_t at;
} __attribute__((packed)) cns_place_of;

static void cns_start_interrupts(void) {
    cns_state.others[0] = (uint64_t)(cns_interrupt_stack + sizeof(cns_interrupt_stack));
    cns_state.others[1] = (uint64_t)cns_error_stacks[1];
    uint64_t state = (uint64_t)&cns_state;
    cns_segments[3] = 103 | (state & 0xFFFFFF) << 16 | (uint64_t)0x89 << 40 | (state >> 24 & 255) << 56;
    cns_segments[4] = state >> 32;
    __asm__ volatile("ltr %w0" : : "r"(24));
    for (int i = 0; i < 48; i++) {
        uint64_t at = (uint64_t)cns_vectors + i * 16;
        cns_handlers[i].low = at;
        cns_handlers[i].code = 8;
        cns_handlers[i].stack_and_kind = 0x8E00 | (i < 32 ? 2 : 1);
        cns_handlers[i].middle = at >> 16;
        cns_handlers[i].high = at >> 32;
    }
    cns_place_of handlers = {sizeof(cns_handlers) - 1, (uint64_t)cns_handlers};
    __asm__ volatile("lidt %0" : : "m"(handlers));
    /* The first line becomes the number 32, as the ones before that are errors. All are quiet but the timer, and the
       one through which the second half comes. */
    static const uint8_t steps[][2] = {{0x20, 0x11}, {0xA0, 0x11}, {0x21, 32}, {0xA1, 40},  {0x21, 4},
                                       {0xA1, 2},    {0x21, 1},    {0xA1, 1},  {0x21, 0xFA}, {0xA1, 0xFF}};
    for (size_t i = 0; i < sizeof(steps) / 2; i++) cns_out(steps[i][0], steps[i][1]);
    __asm__ volatile("sti");
}

/* Interrupts from devices. Each has a line of its own, and each of these numbers has a bit for each line. A line that has
   sent one is quiet until somebody waits for the next one. */
static volatile uint32_t cns_noted, cns_quiet = 0xFFFA;

static void cns_quieten(uint32_t lines) {
    cns_quiet = lines;
    cns_out(0x21, lines);
    cns_out(0xA1, lines >> 8);
}

static void cns_note(uint32_t line) {
    uint16_t place = line < 8 ? 0x20 : 0xA0;
    if (line % 8 == 7) {
        /* This is also what comes if a device has changed its mind. */
        cns_out(place, 0x0B);
        if (!(cns_in(place) & 0x80)) {
            if (line == 15) cns_out(0x20, 0x20);
            return;
        }
    }
    if (line) {
        cns_quieten(cns_quiet | 1 << line);
        cns_noted |= 1 << line;
        cns_has_news = true;
        cns_end_this_turn();
    }
    if (line >= 8) cns_out(0xA0, 0x20);
    cns_out(0x20, 0x20);
}

/* What `Lines` in `devices.rs` says about these. */

static bool cns_has_line(uint32_t line) {
    return cns_noted >> line & 1;
}

static bool cns_take_line(uint32_t line) {
    __asm__ volatile("cli" : : : "memory");
    bool is_there = cns_has_line(line);
    cns_noted &= ~(1 << line);
    __asm__ volatile("sti" : : : "memory");
    return is_there;
}

/* If there was something while the line was quiet, that comes at once. */
static void cns_open_line(uint32_t line) {
    __asm__ volatile("cli" : : : "memory");
    if (!cns_has_line(line)) cns_quieten(cns_quiet & ~(1 << line));
    __asm__ volatile("sti" : : : "memory");
}

/* Rests for this many microseconds, or until a device sends something. */
static void cns_rest_for(int64_t micros) {
    int64_t most = 1000000;
    cns_rest(cns_now() + (micros < most ? micros : most) * 1000, true);
}

/* Lets the tasks wait for these. */
void cns_know_lines(void (*open)(uint32_t), bool (*take)(uint32_t), bool (*has)(uint32_t), void (*rest_for)(int64_t));

void cns_use_lines(void) {
    cns_know_lines(cns_open_line, cns_take_line, cns_has_line, cns_rest_for);
}

/* Ports for the program. */

int64_t cns_read_port(int64_t port) {
    return cns_in(port);
}

int64_t cns_read_port16(int64_t port) {
    uint16_t value;
    __asm__ volatile("inw %1, %0" : "=a"(value) : "Nd"((uint16_t)port));
    return value;
}

int64_t cns_read_port32(int64_t port) {
    uint32_t value;
    __asm__ volatile("inl %1, %0" : "=a"(value) : "Nd"((uint16_t)port));
    return value;
}

void cns_write_port(int64_t port, int64_t value) {
    cns_out(port, value);
}

void cns_write_port16(int64_t port, int64_t value) {
    __asm__ volatile("outw %0, %1" : : "a"((uint16_t)value), "Nd"((uint16_t)port));
}

void cns_write_port32(int64_t port, int64_t value) {
    __asm__ volatile("outl %0, %1" : : "a"((uint32_t)value), "Nd"((uint16_t)port));
}

/* These show the calls and end the program, as with any other error. */
_Noreturn void cns_found_error(uint64_t error, uint64_t address);
_Noreturn void cns_found_no_memory(void);

__attribute__((used)) void cns_interrupt(cns_interruption *found) {
    if (found->number >= 32) return cns_note(found->number - 32);
    uint64_t address;
    __asm__ volatile("movq %%cr2, %0" : "=r"(address));
    bool is_lazy = found->number == 14 && !(found->error & 1) && cns_is_lazy(address);
    if (is_lazy && (cns_page_count > CNS_KEPT_BACK || cns_is_showing) && cns_add_page(address)) {
        memset((void *)(address & -(uint64_t)CNS_PAGE), 0, CNS_PAGE);
        return;
    }
    /* From here on, nobody returns. If there is another error, only this is left to do. */
    static bool is_second;
    if (is_second) {
        cns_say_line("error: there was another error while showing the first one");
        abort();
    }
    is_second = true;
    cns_state.others[1] = (uint64_t)cns_error_stacks[2];
    if (is_lazy) cns_found_no_memory();
    cns_found_error(found->number, address);
}

/* Threads. The library runs the program in one, for a larger stack. While that is there, nobody else has anything to
   do, so it is a call like any other. */

/* The last word of what belongs to a thread is where that is. */
static void cns_use_thread(char *place) {
    size_t size = (size_t)cns_thread_size, filled = cns_thread_filled - cns_thread_start;
    uint64_t *end = (uint64_t *)(place + size);
    memset(place, 0, size + 64);
    memcpy(place, cns_thread_start, filled);
    end[0] = (uint64_t)end;
    /* Where C with `-fstack-protector` looks for a number that nobody knows. */
    end[5] = cns_random();
    __asm__ volatile("wrmsr" : : "c"(0xC0000100), "a"((uint32_t)(uint64_t)end), "d"((uint64_t)end >> 32));
}

/* Calls a function on another stack. */
void cns_call_on(char *top, void *(*run)(void *), void *with);

__asm__(".text\n"
        "cns_call_on:\n"
        "    pushq %rbp\n"
        "    movq %rsp, %rbp\n"
        "    movq %rdi, %rsp\n"
        "    movq %rdx, %rdi\n"
        "    call *%rsi\n"
        "    leave\n"
        "    ret\n");

int CNS_HIDDEN(pthread_attr_init)(size_t *settings) {
    *settings = 8 << 20;
    return 0;
}

int CNS_HIDDEN(pthread_attr_setstacksize)(size_t *settings, size_t size) {
    *settings = size;
    return 0;
}

int CNS_HIDDEN(pthread_create)(uint64_t *thread, const size_t *settings, void *(*run)(void *), void *with) {
    size_t size = *settings;
    char *stack = cns_take_addresses(size);
    char *place = cns_take_addresses((size_t)cns_thread_size + 64);
    *thread = 1;
    cns_use_thread(place);
    cns_call_on(stack + size, run, with);
    return 0;
}

enum { CNS_KEYS = 32 };

static const void *cns_values[CNS_KEYS];

int CNS_HIDDEN(pthread_key_create)(unsigned *key, void (*end)(void *)) {
    static unsigned count;
    if (count == CNS_KEYS) return EAGAIN;
    *key = count++;
    return 0;
}

int CNS_HIDDEN(pthread_setspecific)(unsigned key, const void *value) {
    cns_values[key] = value;
    return 0;
}

void *CNS_HIDDEN(pthread_getspecific)(unsigned key) {
    return (void *)cns_values[key];
}

/* What the library asks of a system. */

long CNS_HIDDEN(write)(int file, const void *bytes, size_t size) {
    cns_say(bytes, size);
    return size;
}

struct cns_piece {
    const void *bytes;
    size_t size;
};

long CNS_HIDDEN(writev)(int file, const struct cns_piece *pieces, int count) {
    long all = 0;
    for (int i = 0; i < count; i++) all += CNS_HIDDEN(write)(file, pieces[i].bytes, pieces[i].size);
    return all;
}

static int cns_errno;

int *CNS_HIDDEN(__errno_location)(void) {
    return &cns_errno;
}

long CNS_HIDDEN(syscall)(long number, char *into, size_t size) {
    /* `getrandom`, and the number of a thread. */
    if (number == 318) {
        for (size_t i = 0; i < size; i++) into[i] = cns_random();
        return size;
    }
    if (number == 186) return 1;
    cns_errno = ENOSYS;
    return -1;
}

long CNS_HIDDEN(sysconf)(int what) {
    /* How large a page is. */
    return what == 30 ? CNS_PAGE : -1;
}

/* An error of the library itself would look for its own file, to say where it is. An error of a request ends the
   calls of its task, but there are no requests. */

#define CNS_NONE(name, result) \
    long name(void) {          \
        cns_errno = ENOENT;    \
        return result;         \
    }

CNS_NONE(CNS_HIDDEN(open64), -1)
CNS_NONE(CNS_HIDDEN(read), -1)
CNS_NONE(CNS_HIDDEN(close), 0)
CNS_NONE(CNS_HIDDEN(lseek64), -1)
CNS_NONE(CNS_HIDDEN(stat64), -1)
CNS_NONE(CNS_HIDDEN(fstat64), -1)
CNS_NONE(CNS_HIDDEN(readlink), -1)
CNS_NONE(CNS_HIDDEN(realpath), 0)
CNS_NONE(CNS_HIDDEN(getcwd), 0)
CNS_NONE(CNS_HIDDEN(pause), 0)
CNS_NONE(CNS_HIDDEN(getenv), 0)
CNS_NONE(CNS_HIDDEN(mmap64), -1)
CNS_NONE(CNS_HIDDEN(munmap), 0)
CNS_NONE(CNS_HIDDEN(dlsym), 0)
CNS_NONE(CNS_HIDDEN(dl_iterate_phdr), 0)
CNS_NONE(CNS_HIDDEN(__xpg_strerror_r), -1)
CNS_NONE(CNS_HIDDEN(pthread_attr_destroy), 0)
CNS_NONE(CNS_HIDDEN(pthread_join), 0)
CNS_NONE(CNS_HIDDEN(pthread_self), 1)
CNS_NONE(CNS_HIDDEN(pthread_setname_np), 0)
CNS_NONE(CNS_HIDDEN(pthread_key_delete), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_Backtrace), 5)
CNS_NONE(CNS_HIDDEN(_Unwind_RaiseException), 5)
CNS_NONE(CNS_HIDDEN(_Unwind_DeleteException), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetIP), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetIPInfo), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetRegionStart), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetTextRelBase), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetDataRelBase), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_GetLanguageSpecificData), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_SetIP), 0)
CNS_NONE(CNS_HIDDEN(_Unwind_SetGR), 0)

_Noreturn void _Unwind_Resume(void) {
    abort();
}

int __gcc_personality_v0(void) {
    return 0;
}

/* The rest after dividing. The processor calculates it exactly, but in several steps if the first number is much
   larger than the second one. */
CNS_OF_C double fmod(double a, double b) {
    long double rest = a, by = b;
    uint16_t state;
    do {
        __asm__ volatile("fprem\n fnstsw %1" : "+t"(rest), "=a"(state) : "u"(by) : "cc");
    } while (state & 0x400);
    return rest;
}

/* What the start calls. */

static _Noreturn void cns_give_up_start(const char *why) {
    cns_say("error: ", 7);
    cns_say_line(why);
    CNS_HIDDEN(_exit)(2);
}

static void cns_start_memory(void) {
    const uint32_t *found = (const uint32_t *)(uint64_t)cns_found;
    uint64_t end = found[0] & 1 ? ((uint64_t)found[2] << 10) + (1 << 20) : 0;
    uint64_t size = cns_left & -(uint64_t)CNS_PAGE, start = (uint64_t)cns_image_end;
    if (start + size > end) cns_give_up_start("this computer has less memory than the program needs");
    cns_new_pages = (char *)start;
    cns_page_count = size / CNS_PAGE;
    /* The first 2 MB also get small pages, without one for the address 0. So using what is not there is an error. */
    uint64_t *first = cns_take_page();
    for (uint64_t i = 0; i < 512; i++) first[i] = i ? i * CNS_PAGE | 3 : 0;
    cns_low_tables[0] = (uint64_t)first | 3;
    __asm__ volatile("movq %0, %%cr3" : : "r"(cns_tables) : "memory");
    for (int form = 0, i = 1; form < CNS_FORMS; form++)
        for (; i <= cns_sizes[form] / 16; i++) cns_form_for[i] = form;
}

__attribute__((used)) _Noreturn void cns_set_up(void) {
    static char thread[4096] __attribute__((aligned(64)));
    cns_start_serial();
    cns_start_memory();
    if ((size_t)cns_thread_size + 64 > sizeof(thread)) cns_give_up_start("a thread needs too much");
    cns_use_thread(thread);
    cns_start_interrupts();
    cns_start_time();
    exit(main());
}
