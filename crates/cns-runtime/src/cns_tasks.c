/* Tasks in native programs: their stacks, changing from one to another, stopping them, and
   Channels. `tasks.rs` decides who is next, with the same code as the VM.

   Several threads can run tasks. Then all that tasks have to do with each other happens behind one
   lock: whatever is here and in `tasks.rs`, but not what the functions of the program do. A thread has
   the lock whenever it changes from one stack to another. So nobody can go on with a task before
   it has really stopped here, and whoever goes on has the lock, and gives it back.

   With CNS_RETURNS, tasks have no stacks, see `cns_saved` in `cns.h`. Then "going on" means that a task is called again,
   and "letting others go on" that its functions return.

   This is there once in each program, and those without tasks do not use it. */

#include "cns.h"

#if defined(__x86_64__) || defined(__aarch64__) || defined(CNS_RETURNS)

#if defined(CNS_BARE) || defined(CNS_RETURNS)
/* Only one thread runs tasks. */
#define CNS_ALONE
#endif

#ifdef CNS_BARE
/* These are in `cns_bare.c`. */
char *cns_take_stacks(size_t size);
void cns_give_back_pages(char *at, size_t size);
/* Whether there is memory at this address. */
bool cns_has_page(uint64_t address);
#elif defined(CNS_RETURNS)
/* There are neither threads nor stacks. */
#elif defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#ifndef _DEFAULT_SOURCE
#define _DEFAULT_SOURCE
#endif
#include <pthread.h>
#include <sys/mman.h>
#endif

/* What `tasks.rs` has. A function that says that a task must wait has also noted what for, so another
   one has to get its turn then. */

void cns_first_task(cns_task *main, int64_t most);
/* The current task goes on after the others. */
void cns_put_off(int64_t needs);
/* Whether there is no room for another task, which needs this much memory. */
bool cns_must_wait_for_room(size_t needs);
void cns_add_task(cns_task *task, int64_t *turn, bool stays);
void cns_add_scope(int64_t limit);
/* Calls what the task has to run. Gives true if there was an error, which ends only its request. */
bool cns_fails(void (*run)(cns_task *), cns_task *task);
void cns_end_task(void);
bool cns_must_join(void);
/* These call `stopped` for each task that is stopped, in the order in which that happens. */
void cns_close_scope(void (*stopped)(cns_task *));
void cns_stop_task(const cns_task *task, void (*stopped)(cns_task *));
/* Stops all tasks that work for the same request as the current one, which is one of them. */
void cns_give_up(void (*stopped)(cns_task *));
/* The task that has its turn now, and how long that is. Gives 0 if some were stopped because a request
   took too long. They have to be cleaned up before asking again. It also gives 0 if nobody can go on now and the program must
   not wait here. Then `turn` is after how many microseconds to ask again, and otherwise -1. */
cns_task *cns_next_task(int64_t *turn, void (*stopped)(cns_task *));
/* The same for one of several threads, which does not wait here. Gives 0 if there is none for it now, or if the time for a
   request is up. It also says how many are left: for any thread, and only for the first one. */
cns_task *cns_take_task(int64_t *turn, bool is_first, size_t *ready, size_t *staying);
/* The current task goes on in another thread than the first one. */
void cns_leave_first(void);
/* How long the next turn of the current task is, which needs this much, or 0 if there is something else to do. This can
   be asked without the lock. */
int64_t cns_next_turn(int64_t needs);
/* When something has to happen next, or INT64_MAX. */
int64_t cns_next_alarm(void);
/* Whether something can happen outside that a task waits for. */
bool cns_is_expected(void);
/* Answers the next request whose time is up. Gives true if this stopped tasks, which have to be cleaned up before the next
   call. */
bool cns_give_up_late(void (*stopped)(cns_task *));
/* How many wait for a thread, any of them. */
size_t cns_count_ready(void);
/* All tasks wait, and nothing can change that. */
_Noreturn void cns_all_wait(void);
void cns_wait_for_task(const cns_task *task);
bool cns_must_wait_for_time(int64_t duration);
bool cns_must_wait_for_task(const cns_task *task, int64_t duration);
void cns_forget_alarm(void);
void cns_wait_for_channel(void);
void cns_wake_task(const cns_task *task);
_Noreturn void cns_too_many_tasks(void);
_Noreturn void cns_no_such_size(int64_t size);
_Noreturn void cns_channel_closed(void);

/* What it has for threads. */

/* How many are to run tasks. */
int cns_count_threads(void);
/* From now on, there is more than one. */
void cns_share_tasks(void);
/* Whether `main` can run in any of them. If there is only one, this changes nothing. */
void cns_let_main_move(bool can);
/* Starts one that calls `run`. Gives false if the system has none left. */
bool cns_start_thread(int number, void (*run)(int));
/* Says that this is the thread with that number. */
void cns_know_thread(int number);
/* Waits until somebody calls this thread, or until then. If `listens` is true, also until something happens outside. It can
   also return for no reason. Gives false if this thread has to look what there is to do. */
bool cns_rest_until(int64_t until, bool listens);
void cns_call_thread(int number);
/* Lets go of everything outside of the program. */
void cns_close_tasks(void);

/* In `cns.c`. */
void cns_runs(cns_here *here);
void cns_share_memory(int threads);
void cns_give_back_piece(size_t kept);

static cns_task *cns_current(void) {
    return (cns_task *)cns_mine();
}

/* Threads. If there is only one, all of this does nothing, and it waits for the clock and the network on the
   stack of whoever has its turn. */

/* A thread that runs tasks. */
typedef struct cns_worker {
    /* What it does if there is nothing to do. This has a stack of its own, as somebody else can go on with any
       task at any time. */
    cns_task idle;
    /* A task that has ended while it still was on its stack. */
    cns_task *ended;
    /* Who stops others here at the moment, and who has to be stopped. */
    cns_task *stopper;
    cns_task *to_stop, **last_to_stop;
    /* How many of those run in other threads, and have not noticed yet. */
    int awaits;
    /* Whether the current task was stopped, or has ended. Then nobody can change back to it. */
    bool is_over;
    /* Whether it waits until somebody calls it, and when it looks by itself. */
    bool rests;
    int64_t until;
} cns_worker;

#ifdef CNS_ALONE
enum { CNS_MOST_THREADS = 1 };
#else
enum { CNS_MOST_THREADS = 64 };
#endif

/* The first one runs `main`, and all tasks that can get to C or raw memory. */
static cns_worker cns_workers[CNS_MOST_THREADS];
/* How many there are, how many there may be, how many rest, and how many were called and are not here yet. */
static int cns_thread_count = 1, cns_most_threads = 1, cns_resting, cns_coming;
/* Which of those that rest listens to what happens outside, if one has to. */
static cns_worker *cns_listener;
/* Whether the program is over once the others have nothing to do. */
static bool cns_is_ending;
/* Whether only the first thread may run some of the tasks that others have started. */
static bool cns_some_stay;

static int cns_number(const cns_worker *worker) {
    return (int)(worker - cns_workers);
}

#ifdef CNS_ALONE
enum { cns_many = false };
void cns_lock_far(void) {}
void cns_unlock_far(void) {}
void cns_let_go_of_lock(void) {}
static inline void cns_lock(void) {}
static inline void cns_unlock(void) {}
static inline void cns_call_later(const cns_worker *worker) {
    (void)worker;
}
#else
extern bool cns_many;

/* How often this thread has taken the lock, and who has to be called when it gives it back, as bits. */
static _Thread_local int cns_locked;
static _Thread_local uint64_t cns_calls;

#ifdef __SANITIZE_THREAD__
/* This knows only one owner for a mutex: the task that took it. Here, another one can give it back. */
static int cns_mutex;

static void cns_take_mutex(void) {
    while (__atomic_exchange_n(&cns_mutex, 1, __ATOMIC_ACQUIRE)) sched_yield();
}

static void cns_give_back_mutex(void) {
    __atomic_store_n(&cns_mutex, 0, __ATOMIC_RELEASE);
}
#elif defined(_WIN32)
static SRWLOCK cns_mutex = SRWLOCK_INIT;

static void cns_take_mutex(void) {
    AcquireSRWLockExclusive(&cns_mutex);
}

static void cns_give_back_mutex(void) {
    ReleaseSRWLockExclusive(&cns_mutex);
}
#else
#ifdef PTHREAD_ADAPTIVE_MUTEX_INITIALIZER_NP
/* What happens behind it takes less time than resting. */
static pthread_mutex_t cns_mutex = PTHREAD_ADAPTIVE_MUTEX_INITIALIZER_NP;
#else
static pthread_mutex_t cns_mutex = PTHREAD_MUTEX_INITIALIZER;
#endif

static void cns_take_mutex(void) {
    pthread_mutex_lock(&cns_mutex);
}

static void cns_give_back_mutex(void) {
    pthread_mutex_unlock(&cns_mutex);
}
#endif

/* These two never become a part of others, see `cns_mine`. Whoever has the lock can take it again. */

__attribute__((noinline)) void cns_lock_far(void) {
    __asm__ volatile("");
    if (!cns_locked++) cns_take_mutex();
}

__attribute__((noinline)) void cns_unlock_far(void) {
    __asm__ volatile("");
    if (--cns_locked) return;
    uint64_t calls = cns_calls;
    cns_calls = 0;
    cns_give_back_mutex();
    for (; calls; calls &= calls - 1) cns_call_thread(__builtin_ctzll(calls));
}

void cns_let_go_of_lock(void) {
    if (!cns_locked) return;
    cns_locked = 1;
    cns_unlock_far();
}

static inline void cns_lock(void) {
    if (cns_many) cns_lock_far();
}

static inline void cns_unlock(void) {
    if (cns_many) cns_unlock_far();
}

/* Calls a thread once this one gives back the lock. */
static __attribute__((noinline)) void cns_call_later(const cns_worker *worker) {
    __asm__ volatile("");
    cns_calls |= UINT64_C(1) << cns_number(worker);
}

/* Lets a thread that rests look for something to do. */
static void cns_call(cns_worker *worker) {
    worker->rests = false;
    cns_resting--;
    cns_coming++;
    cns_call_later(worker);
}

/* Whether one of the threads that rest looks for something to do at this time. */
static bool cns_looks_at(int64_t time) {
    for (int i = 0; i < cns_thread_count; i++)
        if (cns_workers[i].rests && cns_workers[i].until <= time) return true;
    return false;
}

/* Rests until there is something to do. This thread looks at the clock and at what happens outside, unless another one
   that rests does so. */
static void cns_rest(cns_worker *me, int64_t until, bool is_expected) {
    if (cns_looks_at(until)) until = INT64_MAX;
    bool listens = is_expected && !cns_listener;
    if (listens) cns_listener = me;
    cns_give_back_piece(0);
    me->rests = true;
    me->until = until;
    cns_resting++;
    if (cns_is_ending) cns_call_later(cns_workers);
    bool is_called = false;
    while (me->rests) {
        cns_unlock();
        bool is_early = cns_rest_until(until, listens);
        cns_lock();
        is_called = !me->rests;
        if (is_called || is_early) continue;
        me->rests = false;
        cns_resting--;
    }
    if (is_called) cns_coming--;
    if (listens) cns_listener = 0;
}

static void cns_run_thread(int number);

/* There is more to do than this thread can do itself. */
static void cns_call_another(void) {
    if (cns_resting) {
        /* The first one also has its own tasks. */
        for (int i = cns_thread_count - 1; i >= 0; i--)
            if (cns_workers[i].rests) return cns_call(&cns_workers[i]);
    }
    if (cns_thread_count == cns_most_threads) return;
    cns_thread_count++;
    cns_coming++;
    if (cns_start_thread(cns_thread_count - 1, cns_run_thread)) return;
    cns_coming--;
    cns_most_threads = --cns_thread_count;
}

/* If there is something to do, one thread comes. When it is here, it calls the next one if there is still more. */
static void cns_call_for(size_t ready) {
    if (ready && !cns_coming) cns_call_another();
}

/* If this thread does something that takes long, another one has to look at the clock and at what happens outside. */
static void cns_call_to_look(void) {
    if (cns_coming) return;
    int64_t alarm = cns_next_alarm();
    if ((alarm != INT64_MAX && !cns_looks_at(alarm)) || (!cns_listener && cns_is_expected())) cns_call_another();
}

/* The next task for this thread, or 0 if there is none now. */
static cns_task *cns_take(cns_worker *me) {
    int64_t turn = 0;
    size_t ready, staying;
    cns_task *next = cns_take_task(&turn, me == cns_workers, &ready, &staying);
    if (staying && cns_workers->rests) cns_call(cns_workers);
    cns_call_for(ready);
    if (next) next->here.turn = turn;
    /* Others look at the end of each turn. This one can be in C for long. */
    if (next && next->stays) cns_call_to_look();
    return next;
}
#endif

#ifndef CNS_RETURNS
/* Stacks. They take up addresses, but memory only where they are used. Each function looks whether
   there is enough left, so nothing has to be between them. */

/* How large one is, and what the functions of the library and of the system may need of it. */
static size_t cns_stack_size, cns_reserve;

enum {
    /* How many to get from the system at once. */
    CNS_STACKS = 64,
    /* How many of those that nobody uses keep their memory, and how much of it. Most tasks need less.
       Getting it again takes much longer than everything else about a new task. */
#if defined(CNS_WATCH)
    CNS_WARM = 0,
#elif defined(CNS_BARE)
    /* There is much less memory, and it takes less time. */
    CNS_WARM = 16,
#else
    CNS_WARM = 1024,
#endif
    CNS_KEPT = 16 << 10,
#ifdef __x86_64__
    CNS_PAGE = 4 << 10,
#else
    /* The largest that a system for ARM has. Most have smaller ones, and Macs 16 KB. */
    CNS_PAGE = 64 << 10,
#endif
#ifdef _WIN32
    /* What the system may need while a task still runs on a stack that gives memory back. Other programs can have put something
       in front of its functions, to look for viruses. */
    CNS_LOOK = 12 << 10
#else
    /* How much shows whether a stack was used below what is kept. */
    CNS_LOOK = 4 << 10
#endif
};

static char *cns_warm[CNS_WARM + 1];
static int cns_warm_count;
/* Those without memory. */
static char **cns_cold;
static size_t cns_cold_count, cns_cold_room;
/* Those that were never used. */
static char *cns_new_stacks;
static int cns_new_count;

static char *cns_find_stack(void) {
    if (cns_warm_count) return cns_warm[--cns_warm_count];
    if (cns_cold_count) return cns_cold[--cns_cold_count];
    if (!cns_new_count) {
        size_t size = CNS_STACKS * cns_stack_size;
#if defined(CNS_BARE)
        cns_new_stacks = cns_take_stacks(size);
#elif defined(_WIN32)
        cns_new_stacks = VirtualAlloc(0, size, MEM_RESERVE, PAGE_READWRITE);
        if (!cns_new_stacks) cns_too_many_tasks();
#else
        int flags = MAP_PRIVATE | MAP_ANONYMOUS;
#ifdef MAP_NORESERVE
        flags |= MAP_NORESERVE;
#endif
        cns_new_stacks = mmap(0, size, PROT_READ | PROT_WRITE, flags, -1, 0);
        if (cns_new_stacks == MAP_FAILED) cns_too_many_tasks();
#ifdef MADV_NOHUGEPAGE
        /* Otherwise the system may give 2 MB to each of them. */
        madvise(cns_new_stacks, size, MADV_NOHUGEPAGE);
#endif
#endif
        cns_new_count = CNS_STACKS;
    }
    return cns_new_stacks + (size_t)--cns_new_count * cns_stack_size;
}

/* Notes that nobody uses the memory of this one any more, and that it can be given to somebody else. */
static void cns_keep_cold(char *stack) {
    if (cns_cold_count == cns_cold_room) {
        size_t room = cns_cold_room ? 2 * cns_cold_room : CNS_STACKS;
        char **larger = realloc(cns_cold, room * sizeof(char *));
        /* Then its addresses are lost, but nothing else. */
        if (!larger) return;
        cns_cold = larger;
        cns_cold_room = room;
    }
    cns_cold[cns_cold_count++] = stack;
}

#ifdef _WIN32
/* Windows gives a stack memory as it grows. It marks the page after the last one that has some, and notes for each thread where its
   stack is and how far down that has memory. Whoever gets to the marked page has it from then on, and the next one is marked. If an
   error ends calls, only those between these notes count. So they have to be right for each stack, see `cns_switch`. */

/* How much memory a stack has at first, if somebody else writes this much to its top. What its first call needs has to fit in too. */
static size_t cns_opened(size_t used) {
    size_t size = (used + 2 * CNS_PAGE - 1) & ~(size_t)(CNS_PAGE - 1);
    return size < CNS_KEPT ? CNS_KEPT : size;
}

static void cns_open_stack(char *stack, size_t size) {
    char *start = stack + cns_stack_size - size;
    if (VirtualAlloc(start, size, MEM_COMMIT, PAGE_READWRITE) &&
        VirtualAlloc(start - CNS_PAGE, CNS_PAGE, MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD))
        return;
    VirtualFree(stack, cns_stack_size, MEM_DECOMMIT);
    cns_keep_cold(stack);
    cns_too_many_tasks();
}

/* How far down the stack of this thread has memory, as Windows notes it. */
static char *cns_noted(void) {
    char *limit;
    __asm__ volatile("movq %%gs:0x10, %0" : "=r"(limit));
    return limit;
}

static void cns_note(char *limit) {
    __asm__ volatile("movq %0, %%gs:0x10" : : "r"(limit) : "memory");
}
#endif

/* Gives a stack to somebody who first writes this much to its top, from another one. */
static char *cns_take_stack(size_t used) {
#ifdef _WIN32
    bool is_open = cns_warm_count && cns_opened(used) == CNS_KEPT;
#endif
    char *stack = cns_find_stack();
#if defined(_WIN32)
    if (!is_open) cns_open_stack(stack, cns_opened(used));
#elif defined(CNS_WATCH)
    /* Whoever needs more than it should does not get to the next one. */
    mprotect(stack, CNS_PAGE, PROT_NONE);
    mprotect(stack + CNS_PAGE, cns_stack_size - CNS_PAGE, PROT_READ | PROT_WRITE);
#endif
    return stack;
}

/* Whether the current task needed more than what is kept. Calls that go further down leave something in what comes
   after that, such as where to return to. Before, there were only zeros. */
static bool cns_was_deep(const char *stack) {
#ifdef _WIN32
    return cns_noted() < stack + cns_stack_size - CNS_KEPT;
#else
    const char *below = stack + cns_stack_size - CNS_KEPT - CNS_LOOK;
#ifdef CNS_BARE
    /* Looking there would need memory. */
    if (!cns_has_page((uintptr_t)below)) return false;
#endif
    return *below || memcmp(below, below + 1, CNS_LOOK - 1);
#endif
}

/* Gives the memory of the first bytes of a stack back to the system. After that, there are zeros. */
static void cns_give_back_memory(char *stack, size_t size) {
#if defined(CNS_BARE)
    cns_give_back_pages(stack, size);
#elif defined(_WIN32)
    /* If some of it is kept, the page before that has memory, as the stack was deeper. Now it is marked again. */
    size_t marked = size == cns_stack_size ? 0 : CNS_PAGE;
    DWORD before;
    VirtualFree(stack, size - marked, MEM_DECOMMIT);
    if (marked) VirtualProtect(stack + size - marked, marked, PAGE_READWRITE | PAGE_GUARD, &before);
#elif defined(__linux__)
    madvise(stack, size, MADV_DONTNEED);
#else
    /* Elsewhere, that does not have to give anything back, or can leave what was there. */
    mmap(stack, size, PROT_READ | PROT_WRITE, MAP_FIXED | MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
#endif
}

/* To be called at the end of a task, on its stack. It is better to do this here than behind the lock. Gives false if
   somebody else has to do it, as the task still uses more than what is kept. */
static bool cns_tidy(char *stack) {
    if (CNS_WARM && cns_was_deep(stack)) {
        size_t size = cns_stack_size - CNS_KEPT;
        if ((char *)__builtin_frame_address(0) < stack + size + CNS_LOOK) return false;
        cns_give_back_memory(stack, size);
#ifdef _WIN32
        cns_note(stack + size);
#endif
    }
    return true;
}

static void cns_give_back_stack(char *stack, bool is_tidy) {
    if (cns_warm_count != CNS_WARM) {
        if (!is_tidy) cns_give_back_memory(stack, cns_stack_size - CNS_KEPT);
        cns_warm[cns_warm_count++] = stack;
        return;
    }
    cns_give_back_memory(stack, cns_stack_size);
#if defined(CNS_WATCH) && !defined(_WIN32)
    /* Nor does anybody who still thinks that the task is there. */
    mprotect(stack, cns_stack_size, PROT_NONE);
#endif
    cns_keep_cold(stack);
}

/* Writes where the stack is to `from`, and goes on with the one at `to`. For the C compiler this is a
   call like any other. So only the registers that a function has to leave as they are have to be
   kept, and they are on the stack. */
void cns_switch(void **from, void *to);

/* What a function of C is called in assembly. On macOS, there is a `_` before it. */
#define CNS_TEXT(what) #what
#define CNS_QUOTED(what) CNS_TEXT(what)
#define CNS_NAME(name) CNS_QUOTED(__USER_LABEL_PREFIX__) name

#ifdef __ELF__
#define CNS_FUNCTION(name) ".globl " CNS_NAME(name) "\n.type " CNS_NAME(name) ", %function\n" CNS_NAME(name) ":\n"
#else
#define CNS_FUNCTION(name) ".globl " CNS_NAME(name) "\n" CNS_NAME(name) ":\n"
#endif

#if defined(_WIN32)

/* Functions have to leave more registers as they are there. And what Windows notes for a thread belongs to the stack: where it
   starts, how far down it has memory, where it ends, and how much of it has to be left for a report if there is no more. A new stack is not
   aligned in the same way as one that somebody has left, which `movups` allows. */
__asm__(".text\n" CNS_FUNCTION("cns_switch")
        "    pushq %rbp\n"
        "    pushq %rbx\n"
        "    pushq %rdi\n"
        "    pushq %rsi\n"
        "    pushq %r12\n"
        "    pushq %r13\n"
        "    pushq %r14\n"
        "    pushq %r15\n"
        "    subq $168, %rsp\n"
        "    movups %xmm6, (%rsp)\n"
        "    movups %xmm7, 16(%rsp)\n"
        "    movups %xmm8, 32(%rsp)\n"
        "    movups %xmm9, 48(%rsp)\n"
        "    movups %xmm10, 64(%rsp)\n"
        "    movups %xmm11, 80(%rsp)\n"
        "    movups %xmm12, 96(%rsp)\n"
        "    movups %xmm13, 112(%rsp)\n"
        "    movups %xmm14, 128(%rsp)\n"
        "    movups %xmm15, 144(%rsp)\n"
        "    pushq %gs:0x08\n"
        "    pushq %gs:0x10\n"
        "    pushq %gs:0x1478\n"
        "    movl %gs:0x1748, %eax\n"
        "    pushq %rax\n"
        "    movq %rsp, (%rcx)\n"
        "    movq %rdx, %rsp\n"
        "    popq %rax\n"
        "    movl %eax, %gs:0x1748\n"
        "    popq %gs:0x1478\n"
        "    popq %gs:0x10\n"
        "    popq %gs:0x08\n"
        "    movups (%rsp), %xmm6\n"
        "    movups 16(%rsp), %xmm7\n"
        "    movups 32(%rsp), %xmm8\n"
        "    movups 48(%rsp), %xmm9\n"
        "    movups 64(%rsp), %xmm10\n"
        "    movups 80(%rsp), %xmm11\n"
        "    movups 96(%rsp), %xmm12\n"
        "    movups 112(%rsp), %xmm13\n"
        "    movups 128(%rsp), %xmm14\n"
        "    movups 144(%rsp), %xmm15\n"
        "    addq $168, %rsp\n"
        "    popq %r15\n"
        "    popq %r14\n"
        "    popq %r13\n"
        "    popq %r12\n"
        "    popq %rsi\n"
        "    popq %rdi\n"
        "    popq %rbx\n"
        "    popq %rbp\n"
        "    ret\n");

/* How far down the stack had memory when somebody changed to another one. */
static char *cns_last_noted(const cns_task *task) {
    return ((char **)task->stack)[2];
}

/* Prepares a stack such that `cns_switch` to it calls `start`, below what was written to its top. */
static void *cns_prepare_stack(char *stack, size_t used, void (*start)(void)) {
    char *top = stack + cns_stack_size;
    void **next = (void **)(top - used);
    /* A function may write here. */
    next -= 4;
    /* Where a call would leave the address to return to. */
    *--next = 0;
    *--next = (void *)start;
    /* The registers, which start with 0. */
    for (int i = 0; i < 8 + 168 / 8; i++) *--next = 0;
    *--next = top;
    *--next = top - cns_opened(used);
    *--next = stack;
    *--next = 0;
    return next;
}

#elif defined(__x86_64__)

__asm__(".text\n" CNS_FUNCTION("cns_switch")
        "    pushq %rbp\n"
        "    pushq %rbx\n"
        "    pushq %r12\n"
        "    pushq %r13\n"
        "    pushq %r14\n"
        "    pushq %r15\n"
        "    movq %rsp, (%rdi)\n"
        "    movq %rsi, %rsp\n"
        "    popq %r15\n"
        "    popq %r14\n"
        "    popq %r13\n"
        "    popq %r12\n"
        "    popq %rbx\n"
        "    popq %rbp\n"
        "    ret\n");

/* Prepares a stack such that `cns_switch` to it calls `start`, below what was written to its top. */
static void *cns_prepare_stack(char *stack, size_t used, void (*start)(void)) {
    void **next = (void **)(stack + cns_stack_size - used);
    /* Where a call would leave the address to return to. */
    *--next = 0;
    *--next = (void *)start;
    for (int i = 0; i < 6; i++) *--next = 0;
    return next;
}

#else

/* Besides those for numbers and addresses, functions have to leave the lower half of eight registers
   for Floats as it is. The second one is where a new task begins: it calls what is in x19, and has
   nowhere to return to. */
__asm__(".text\n"
        ".p2align 2\n" CNS_FUNCTION("cns_switch")
        "    sub sp, sp, #160\n"
        "    stp x19, x20, [sp]\n"
        "    stp x21, x22, [sp, #16]\n"
        "    stp x23, x24, [sp, #32]\n"
        "    stp x25, x26, [sp, #48]\n"
        "    stp x27, x28, [sp, #64]\n"
        "    stp x29, x30, [sp, #80]\n"
        "    stp d8, d9, [sp, #96]\n"
        "    stp d10, d11, [sp, #112]\n"
        "    stp d12, d13, [sp, #128]\n"
        "    stp d14, d15, [sp, #144]\n"
        "    mov x9, sp\n"
        "    str x9, [x0]\n"
        "    mov sp, x1\n"
        "    ldp x19, x20, [sp]\n"
        "    ldp x21, x22, [sp, #16]\n"
        "    ldp x23, x24, [sp, #32]\n"
        "    ldp x25, x26, [sp, #48]\n"
        "    ldp x27, x28, [sp, #64]\n"
        "    ldp x29, x30, [sp, #80]\n"
        "    ldp d8, d9, [sp, #96]\n"
        "    ldp d10, d11, [sp, #112]\n"
        "    ldp d12, d13, [sp, #128]\n"
        "    ldp d14, d15, [sp, #144]\n"
        "    add sp, sp, #160\n"
        "    ret\n" CNS_FUNCTION("cns_begin")
        "    mov x16, x19\n"
        "    mov x30, #0\n"
        "    br x16\n");

void cns_begin(void);

/* Prepares a stack such that `cns_switch` to it calls `start`, below what was written to its top. */
static void *cns_prepare_stack(char *stack, size_t used, void (*start)(void)) {
    void **next = (void **)(stack + cns_stack_size - used) - 20;
    for (int i = 0; i < 20; i++) next[i] = 0;
    next[0] = (void *)start;
    next[11] = (void *)cns_begin;
    return next;
}

#endif

#if !defined(CNS_BARE) && !defined(_WIN32)
/* Calls this on the stack that begins at `top`, and then goes on with the current one. */
void cns_call_on(void (*call)(void *), void *values, char *top);

#ifdef __x86_64__
__asm__(".text\n" CNS_FUNCTION("cns_call_on")
        "    .cfi_startproc\n"
        "    pushq %rbp\n"
        "    .cfi_def_cfa_offset 16\n"
        "    .cfi_offset %rbp, -16\n"
        "    movq %rsp, %rbp\n"
        "    .cfi_def_cfa_register %rbp\n"
        "    movq %rdi, %rax\n"
        "    movq %rsi, %rdi\n"
        "    movq %rdx, %rsp\n"
        "    call *%rax\n"
        "    movq %rbp, %rsp\n"
        "    popq %rbp\n"
        "    .cfi_def_cfa %rsp, 8\n"
        "    ret\n"
        "    .cfi_endproc\n");
#else
__asm__(".text\n"
        ".p2align 2\n" CNS_FUNCTION("cns_call_on")
        "    .cfi_startproc\n"
        "    stp x29, x30, [sp, #-16]!\n"
        "    mov x29, sp\n"
        "    .cfi_def_cfa x29, 16\n"
        "    .cfi_offset x30, -8\n"
        "    .cfi_offset x29, -16\n"
        "    mov x9, x0\n"
        "    mov x0, x1\n"
        "    mov sp, x2\n"
        "    blr x9\n"
        "    mov sp, x29\n"
        "    ldp x29, x30, [sp], #16\n"
        "    ret\n"
        "    .cfi_endproc\n");
#endif

void cns_call_for_java(cns_here *me, void (*call)(void *), void *values) {
    /* `main` is on that stack anyway, and so is a function that C has called back. */
    if (me == &cns_main.here || me->in_c > 1) return call(values);
    char *limit = me->limit;
    me->limit = cns_end - CNS_STACK_FOR_C + cns_reserve;
    cns_call_on(call, values, (char *)((uintptr_t)cns_end & ~(uintptr_t)15));
    me->limit = limit;
}
#endif

/* What GCC can use to look for places that two threads use without a lock. It has to know about stacks. */
#ifdef __SANITIZE_THREAD__
void *__tsan_get_current_fiber(void);
void *__tsan_create_fiber(unsigned flags);
void __tsan_destroy_fiber(void *fiber);
void __tsan_switch_to_fiber(void *fiber, unsigned flags);
#endif

static char *cns_stack_of(cns_task *task) {
    return task->here.limit - cns_reserve;
}

static void cns_free_task(cns_task *task) {
    /* Then nobody else needs its results, unless they are there already. */
    cns_drop(task->handle);
#ifdef CNS_WATCH
    __atomic_fetch_sub(&cns_objects, 1, __ATOMIC_RELAXED);
#endif
#ifdef __SANITIZE_THREAD__
    __tsan_destroy_fiber(task->fiber);
#endif
    char *stack = cns_stack_of(task);
#ifdef _WIN32
    /* What comes after that can need more once again. Whoever gets this stack next has to know where the marked page is. */
    task->is_tidy = cns_last_noted(task) == stack + cns_stack_size - CNS_KEPT;
#endif
    cns_give_back_stack(stack, task->is_tidy);
}

/* To be called on each stack that somebody has changed to. */
static void cns_arrived(cns_task *me) {
    cns_worker *worker = me->worker;
    if (worker->ended) {
        cns_free_task(worker->ended);
        worker->ended = 0;
    }
}
#else
/* Without stacks. */

/* All of it can be for any variable. */
static size_t cns_whole(size_t size) {
    return (size + 15) & ~(size_t)15;
}

void *cns_put_away(cns_here *here, size_t size) {
    cns_task *me = (cns_task *)here;
    size = cns_whole(size);
    if (size > me->room - me->used) {
        size_t room = 2 * me->room + size;
        char *larger = realloc(me->saved, room);
        if (!larger) cns_no_memory_at_all();
        me->saved = larger;
        me->room = room;
    }
    cns_saved *saved = (cns_saved *)(me->saved + me->used);
    saved->size = (uint32_t)size;
    me->used += size;
    return saved;
}

const void *cns_take_back(cns_here *here, size_t size) {
    cns_task *me = (cns_task *)here;
    me->used -= cns_whole(size);
    here->comes_back = me->used;
    return me->saved + me->used;
}

/* Shows where the task waits, for a report. Its calls are only in what they have put away. */
static void cns_note_calls(cns_task *me) {
    const cns_frame *first = me->here.top, **up = &me->here.top;
    for (size_t at = 0; at < me->used;) {
        cns_saved *saved = (cns_saved *)(me->saved + at);
        at += saved->size;
        /* Not all functions have a frame. */
        if (!saved->frame.function) continue;
        *up = &saved->frame;
        up = &saved->frame.up;
    }
    *up = first;
}

/* Where the calls of a task begin that were not made by itself. */
static const cns_frame *cns_origin(const cns_task *task) {
    return task == &cns_main ? 0 : &task->origin;
}

/* A task with room for these arguments. The calls that have led to it are copied, as those of the current task do not stay
   where they are. That one cannot end before this one, so what comes above them does. */
static cns_task *cns_new_task(const cns_task *me, size_t args, void (*run)(cns_task *)) {
    const cns_frame *from = me->here.top, *end = cns_origin(me);
    size_t calls = 0;
    for (const cns_frame *call = from->up; call != end; call = call->up) calls++;
    size_t before = cns_whole(sizeof(cns_task) + calls * sizeof(cns_frame));
    cns_task *task = malloc(before + args);
    if (!task) cns_too_many_tasks();
    *task = (cns_task){.here = {.limit = me->here.limit}, .run = run, .args = (char *)task + before, .origin = *from};
    cns_frame *last = &task->origin, *next = (cns_frame *)(task + 1);
    while ((from = from->up) != end) {
        *next = *from;
        last->up = next;
        last = next++;
    }
    return task;
}

static void cns_free_task(cns_task *task) {
    /* Then nobody else needs its results, unless they are there already. */
    cns_drop(task->handle);
#ifdef CNS_WATCH
    cns_objects--;
#endif
    free(task->saved);
    free(task->kept);
    free(task);
}
#endif

void cns_call_for_others(cns_here *me) {
    me->leaves_some = false;
#ifndef CNS_ALONE
    if (!cns_many) return;
    cns_lock();
    cns_call_for(cns_count_ready());
    cns_unlock();
#endif
}

#ifndef CNS_ALONE
/* The same before something that takes long. Whoever calls this has the lock. */
static void cns_call_for_all(cns_here *me) {
    cns_call_for_others(me);
    cns_call_to_look();
}
#endif

/* Somebody else can go on now. */
static void cns_leaves_some(cns_task *me) {
    me->here.leaves_some = true;
    /* C has called this, and can go on for long. */
    if (me->here.in_c) cns_call_for_others(&me->here);
}

#ifndef CNS_RETURNS
/* Goes on with this task in this thread. Returns when somebody changes back, maybe in another one. */
static void cns_change_to(cns_worker *worker, cns_task *me, cns_task *next) {
    next->worker = worker;
    if (next == me) return;
    cns_runs(&next->here);
#ifdef __SANITIZE_THREAD__
    if (!me->fiber) me->fiber = __tsan_get_current_fiber();
    __tsan_switch_to_fiber(next->fiber, 0);
#endif
    cns_switch(&me->stack, next->stack);
    cns_arrived(me);
}
#else
/* Calls a task that was stopped, so that it frees what it holds. */
static void cns_change_to(cns_worker *worker, cns_task *me, cns_task *stopped) {
    cns_here *here = &stopped->here;
    here->pauses = false;
    here->comes_back = stopped->used;
    here->top = &stopped->origin;
    /* It also has to look whether it was stopped where it waits for its next turn. */
    here->turn = -1;
    cns_runs(here);
    stopped->run(stopped);
    cns_runs(&me->here);
}
#endif

/* Stopping. */

static void cns_leave_channel(cns_task *task) {
    cns_channel *channel = task->channel;
    *(task->before ? &task->before->after : &channel->waiting) = task->after;
    *(task->after ? &task->after->before : &channel->last_waiting) = task->before;
    task->channel = 0;
}

/* It is no longer there for anybody. */
static void cns_stopped(cns_task *task) {
    cns_worker *worker = cns_current()->worker;
    if (task->handle) task->handle->task = 0;
    if (task->channel) cns_leave_channel(task);
    if (task == cns_current()) {
        worker->is_over = true;
        return;
    }
    if (task->worker) {
        /* It looks for this at the end of its turn, or when it needs the lock. */
        __atomic_store_n(&task->stopped_by, worker, __ATOMIC_RELAXED);
        worker->awaits++;
        return;
    }
    task->after = 0;
    if (!worker->to_stop) worker->last_to_stop = &worker->to_stop;
    *worker->last_to_stop = task;
    worker->last_to_stop = &task->after;
}

/* Lets each of them free what it holds, and waits for those in other threads. */
static void cns_clean_up(cns_task *me) {
    cns_worker *worker = me->worker;
    cns_task *task = worker->to_stop;
    worker->to_stop = 0;
    worker->stopper = me;
    while (task) {
        cns_task *next = task->after;
        task->here.stopping = true;
        cns_change_to(worker, me, task);
        cns_free_task(task);
        task = next;
    }
    worker->stopper = 0;
#ifndef CNS_ALONE
    /* That can take until they are done with C or a file. */
    if (worker->awaits) cns_call_for_all(&me->here);
    while (worker->awaits) {
        cns_unlock();
        cns_rest_until(INT64_MAX, false);
        cns_lock();
    }
#endif
}

/* Whether another thread has stopped the current task. Then it is no longer in the schedule, so it must not
   do anything there. */
static bool cns_was_stopped(cns_task *me) {
    return __atomic_load_n(&me->stopped_by, __ATOMIC_RELAXED);
}

/* For the library. */
bool cns_is_stopped(void) {
    return cns_was_stopped(cns_current());
}

/* Takes the lock, for something that this task does with others. Gives false, and does not take it, if the task was
   stopped. */
static bool cns_enter(cns_task *me) {
#ifdef CNS_RETURNS
    /* It can come back to a call that had to wait. */
    return !me->here.stopping;
#else
    cns_lock();
    if (!cns_was_stopped(me)) return true;
    cns_unlock();
    return false;
#endif
}

/* The task has to return, as it was stopped. */
static bool cns_leaves(cns_task *me) {
    me->here.stopping = true;
    return true;
}

#ifdef CNS_RETURNS
/* Lets others have their turns once the functions of this task have returned. So this gives true in any case. */
static bool cns_go_on(cns_here *here) {
    if (here->in_c) cns_waits_in_c();
    here->pauses = true;
    return here->stopping = true;
}
#else
/* The task that has its turn now. Gives 0 if the current one was stopped meanwhile. */
static cns_task *cns_find_next(cns_task *me) {
    cns_task *next;
    int64_t turn;
    while (!(next = cns_next_task(&turn, cns_stopped))) {
        cns_clean_up(me);
        if (me->worker->is_over) return 0;
    }
    next->here.turn = turn;
    return next;
}

/* Lets others have their turns. With several threads, whoever calls this has the lock before and after it. Gives true if the
   task has to return, as it was stopped. */
static bool cns_go_on(cns_here *here) {
    cns_task *me = (cns_task *)here;
    if (me->here.in_c) cns_waits_in_c();
    cns_worker *worker = me->worker;
    cns_task *next;
#ifndef CNS_ALONE
    if (cns_many) {
        next = cns_take(worker);
        me->here.leaves_some = false;
        /* Others can wake this task and go on with it before this thread has something to do. */
        if (!next) next = &worker->idle;
    } else
#endif
        next = cns_find_next(me);
    if (!next) return cns_leaves(me);
    me->worker = 0;
    cns_change_to(worker, me, next);
    return me->here.stopping;
}
#endif

void cns_takes_long(cns_here *here) {
#ifndef CNS_ALONE
    cns_task *me = (cns_task *)here;
    if (!cns_many) return;
    if (!cns_enter(me)) {
        cns_leaves(me);
        return;
    }
    if ((cns_main.stays || cns_some_stay) && !me->stays && me->worker == cns_workers) {
        if (cns_thread_count == 1) cns_call_another();
        /* There may be no other thread. */
        if (cns_thread_count > 1) {
            cns_leave_first();
            cns_go_on(here);
        }
    }
    if (!here->stopping) cns_call_for_all(here);
    cns_unlock();
#endif
}

/* The library still has the lock, see `or_wait` in `tasks.rs`. */
bool cns_wait_outside(cns_here *here) {
    bool stops = cns_was_stopped((cns_task *)here) ? cns_leaves((cns_task *)here) : cns_go_on(here);
    cns_unlock();
    return stops;
}

bool cns_end_turn(cns_here *here, int64_t needs) {
    /* The turn ends once C is done. */
    if (here->in_c) return false;
    cns_task *me = (cns_task *)here;
    if (cns_many && !cns_was_stopped(me)) {
        int64_t turn = cns_next_turn(needs);
        if (turn) {
            here->turn = turn - needs;
            return false;
        }
    }
    if (!cns_enter(me)) return cns_leaves(me);
    cns_put_off(needs);
    bool stops = cns_go_on(here);
    cns_unlock();
    here->turn -= needs;
    return stops;
}

#ifndef CNS_ALONE
/* What a thread does on its own stack. It has the lock. */
static _Noreturn void cns_idle(void) {
    cns_worker *me = cns_current()->worker;
    cns_arrived(&me->idle);
    while (true) {
        /* This happens on no other stack: somebody else could go on with a task while others are cleaned up on its own. */
        while (cns_give_up_late(cns_stopped)) cns_clean_up(&me->idle);
        cns_task *next = cns_take(me);
        if (next) {
            cns_change_to(me, &me->idle, next);
            continue;
        }
        int64_t alarm = cns_next_alarm();
        bool is_expected = cns_is_expected();
        if (alarm == INT64_MAX && !is_expected && cns_resting + 1 == cns_thread_count) cns_all_wait();
        cns_rest(me, alarm, is_expected);
    }
}

/* Each but the first one begins with this. */
static void cns_run_thread(int number) {
    cns_worker *me = &cns_workers[number];
    me->idle.worker = me;
    cns_runs(&me->idle.here);
    cns_know_thread(number);
    cns_lock();
    cns_coming--;
    cns_idle();
}

/* From now on, tasks can run in several threads. The others are started when there is something to do. */
static void cns_use_threads(int count) {
    cns_most_threads = count < CNS_MOST_THREADS ? count : CNS_MOST_THREADS;
    cns_share_memory(cns_most_threads);
    cns_share_tasks();
    cns_know_thread(0);
    cns_task *idle = &cns_workers->idle;
    char *stack = cns_take_stack(0);
    idle->here.limit = stack + cns_reserve;
    idle->stack = cns_prepare_stack(stack, 0, cns_idle);
#ifdef __SANITIZE_THREAD__
    idle->fiber = __tsan_create_fiber(0);
#endif
}

static void cns_move_main(bool can) {
    cns_main.stays = !can;
    cns_let_main_move(can);
}

void cns_free_main(void) {
    cns_move_main(true);
}

/* Waits until all others rest. */
static void cns_wait_for_others(void) {
    while (cns_resting + 1 != cns_thread_count) {
        cns_unlock();
        cns_rest_until(INT64_MAX, false);
        cns_lock();
    }
}
#endif

void cns_end_tasks(void) {
#ifndef CNS_ALONE
    cns_lock();
    if (cns_main.worker != cns_workers) {
        /* It has to end where it began. */
        cns_move_main(false);
        cns_put_off(0);
        cns_go_on(&cns_main.here);
    }
    /* There are no other tasks any more, but some threads may still free the last ones. */
    cns_is_ending = true;
    cns_wait_for_others();
    cns_unlock();
#endif
    cns_close_tasks();
#ifndef CNS_ALONE
    /* Until then, something could still arrive. */
    cns_lock();
    cns_wait_for_others();
    cns_unlock();
#endif
#ifdef CNS_RETURNS
    free(cns_main.saved);
    free(cns_main.kept);
#endif
}

void cns_start_tasks(int64_t most, size_t stack, bool is_free) {
#ifndef CNS_RETURNS
#ifdef CNS_WATCH
    /* Simulated databases are on the stack of whoever uses them. The real ones have their own. */
    if (stack < 4 << 20) stack = 4 << 20;
#endif
    cns_stack_size = stack;
    cns_reserve = stack / 4;
#endif
    cns_main.worker = cns_workers;
    cns_main.stays = true;
    cns_first_task(&cns_main, most);
#ifndef CNS_ALONE
    int count = is_free ? cns_count_threads() : 1;
    if (count > 1) cns_use_threads(count);
#endif
}

/* Whoever waits for the results of this task can have them now. */
static void cns_show_results(cns_task *me) {
    me->handle->task = 0;
    __atomic_store_n(&me->handle->head.size, 1, __ATOMIC_RELEASE);
}

#ifdef CNS_RETURNS
/* A page can only show something, or hear of a key, while nobody runs here. So it has its turn after this many microseconds. */
enum { CNS_LONG = 8000 };

#ifdef __wasm__
/* How many have passed. */
int64_t cns_page_time(void);
#else
/* There is no page. */
static int64_t cns_page_time(void) {
    return 0;
}
#endif

/* Lets a task go on until it waits. Gives whether it has ended instead. */
static bool cns_has_ended(cns_task *me) {
    cns_worker *worker = cns_workers;
    me->worker = worker;
    me->here.stopping = me->here.pauses = false;
    me->here.comes_back = me->used;
    me->here.top = cns_origin(me);
    cns_runs(&me->here);
    bool fails = cns_fails(me->run, me);
    if (!fails && me->here.pauses) {
        cns_note_calls(me);
        me->worker = 0;
        return false;
    }
    if (me == &cns_main) return true;
    if (fails) {
        /* Its calls are gone, but nobody else knows yet. */
        me->here.top = &me->origin;
        cns_give_up(cns_stopped);
        cns_clean_up(me);
    } else {
        cns_show_results(me);
        cns_end_task();
    }
    worker->is_over = false;
    cns_free_task(me);
    return true;
}

int64_t cns_run_tasks(void (*first)(cns_task *)) {
    cns_worker *worker = cns_workers;
    cns_task *next = 0;
    if (!cns_main.run) {
        worker->idle.worker = worker;
        cns_main.run = first;
        next = &cns_main;
    }
    int64_t start = cns_page_time();
    while (true) {
        if (next) {
            if (cns_has_ended(next) && next == &cns_main) return -1;
            if (cns_page_time() - start > CNS_LONG) return 0;
        }
        /* None of them has its turn now. So any of them can be stopped. */
        cns_runs(&worker->idle.here);
        int64_t turn;
        next = cns_next_task(&turn, cns_stopped);
        if (next)
            next->here.turn = turn;
        else if (turn < 0)
            cns_clean_up(&worker->idle);
        else
            return turn;
    }
}
#else
/* What a task does, on its own stack. */
static void cns_run_task(void) {
    cns_task *me = cns_current();
    cns_arrived(me);
    cns_unlock();
    bool fails = cns_fails(me->run, me);
    me->is_tidy = cns_tidy(cns_stack_of(me));
    cns_lock();
    cns_worker *worker = me->worker;
    if (cns_was_stopped(me)) {
        /* It can still have come to its end. */
        if (!fails && !me->here.stopping) cns_show_results(me);
        if (--me->stopped_by->awaits == 0) cns_call_later(me->stopped_by);
    } else if (fails) {
        /* Its calls are gone, but nobody else knows yet. */
        me->here.top = &me->origin;
        cns_give_up(cns_stopped);
        cns_clean_up(me);
    } else if (!me->here.stopping) {
        cns_show_results(me);
        cns_end_task();
    } else if (worker->stopper) {
        cns_change_to(worker, me, worker->stopper);
    }
    /* It has ended, so it can no longer be stopped. */
    worker->is_over = false;
    cns_task *next;
#ifndef CNS_ALONE
    if (cns_many) {
        next = cns_take(worker);
        if (!next) next = &worker->idle;
    } else
#endif
        next = cns_find_next(me);
    worker->ended = me;
    cns_change_to(worker, me, next);
    abort();
}
#endif

void cns_open_scope(cns_here *me) {
    cns_open_limited(me, INT64_MAX);
}

/* If the task was stopped, it finds that out before the next thing that it does in this scope. The same goes for the
   others here that do not say it. */
void cns_open_limited(cns_here *me, int64_t limit) {
    if (!cns_enter((cns_task *)me)) return;
    cns_add_scope(limit);
    cns_unlock();
}

bool cns_join_scope(cns_here *here) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return cns_leaves(me);
    bool stops = false;
    while (!stops && cns_must_join()) stops = cns_go_on(here);
    cns_unlock();
    return stops;
}

void cns_cancel_scope(cns_here *here) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return;
    cns_close_scope(cns_stopped);
    cns_clean_up(me);
    cns_unlock();
}

void cns_cancel(cns_here *here, cns_handle *handle) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return;
    if (handle->task) {
        cns_stop_task(handle->task, cns_stopped);
        cns_clean_up(me);
    }
    cns_unlock();
}

/* Starting. */

/* What counts two references, one of them for another task. With only one thread, nothing is marked. */
#ifdef CNS_ALONE
enum { CNS_TWO = 2 };
#else
enum { CNS_TWO = -2 };
#endif

cns_task *cns_spawn(cns_here *here, const cns_kind *kind, size_t args, void (*run)(cns_task *)) {
#ifndef CNS_RETURNS
    /* They are on the stack too, and the function needs a copy of them. */
    if (args > (cns_stack_size - cns_reserve) / 4) cns_too_deep();
#endif
    size_t size = sizeof(cns_handle) + kind->item;
    cns_task *me = (cns_task *)here;
    while (true) {
        if (cns_steps(here, 1)) return 0;
        if (!cns_enter(me)) return cns_leaves(me), (cns_task *)0;
        if (!cns_must_wait_for_room(size + CNS_OBJECT)) break;
        bool stops = cns_go_on(here);
        cns_unlock();
        if (stops) return 0;
    }
#ifdef CNS_RETURNS
    cns_task *task = cns_new_task(me, args, run);
    cns_handle *handle = cns_allocate(size);
    *handle = (cns_handle){.head = {.refs = CNS_TWO, .room = 1, .kind = kind}, .task = task};
    task->handle = handle;
#else
    /* The task itself is at the top of its stack, and what it gets comes next. */
    size_t used = (sizeof(cns_task) + args + 15) & ~(size_t)15;
    char *stack = cns_take_stack(used);
    cns_unlock();
    cns_handle *handle = cns_allocate(size);
    cns_task *task = (cns_task *)(stack + cns_stack_size) - 1;
    /* One reference is for the task. */
    *handle = (cns_handle){.head = {.refs = CNS_TWO, .room = 1, .kind = kind}, .task = task};
    *task = (cns_task){.here = {.limit = stack + cns_reserve},
                       .stack = cns_prepare_stack(stack, used, cns_run_task),
                       .run = run,
                       .args = stack + cns_stack_size - used,
                       .handle = handle,
                       .origin = *me->here.top};
#endif
    task->origin.at |= CNS_STARTED;
    task->here.top = &task->origin;
#ifdef CNS_WATCH
    __atomic_fetch_add(&cns_objects, 1, __ATOMIC_RELAXED);
#endif
#ifdef __SANITIZE_THREAD__
    task->fiber = __tsan_create_fiber(0);
#endif
    return task;
}

void cns_launch(cns_here *here, cns_task *task, bool stays) {
    cns_task *me = (cns_task *)here;
    task->stays = stays;
    cns_lock();
    if (stays) cns_some_stay = true;
    if (cns_was_stopped(me)) {
        /* This one was not in any scope yet, so nobody else stops it. */
        task->handle->task = 0;
        task->here.stopping = true;
        me->worker->stopper = me;
        cns_change_to(me->worker, me, task);
        me->worker->stopper = 0;
        cns_free_task(task);
    } else {
        cns_add_task(task, &me->here.turn, stays);
        cns_leaves_some(me);
    }
    cns_unlock();
}

/* Waiting. */

bool cns_wait(cns_here *here, cns_handle *handle) {
    if (__atomic_load_n(&handle->head.size, __ATOMIC_ACQUIRE) && !here->stopping) return false;
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return cns_leaves(me);
    bool stops = false;
    while (!stops && !handle->head.size) {
        cns_wait_for_task(handle->task);
        stops = cns_go_on(here);
    }
    cns_unlock();
    return stops;
}

bool cns_wait_at_most(cns_here *here, cns_handle *handle, int64_t duration, bool *is_done) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return cns_leaves(me);
    bool stops = false;
    while (!stops && !handle->head.size && cns_must_wait_for_task(handle->task, duration)) stops = cns_go_on(here);
    if (!stops) {
        *is_done = handle->head.size;
        if (*is_done) cns_forget_alarm();
    }
    cns_unlock();
    return stops;
}

bool cns_sleep(cns_here *here, int64_t duration) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter(me)) return cns_leaves(me);
    bool stops = false;
    while (!stops && cns_must_wait_for_time(duration)) stops = cns_go_on(here);
    cns_unlock();
    return stops;
}

/* Channels. */

cns_channel *cns_new_channel(const cns_kind *kind, int64_t size) {
    if (size < 1) cns_no_such_size(size);
    cns_channel *channel = cns_allocate(sizeof(cns_channel));
    *channel = (cns_channel){.head = {.refs = 1, .kind = kind}, .most = size};
    return channel;
}

/* Adds a value at the end. The channel is not full. */
static void cns_push_value(cns_channel *channel, const void *value) {
    size_t item = channel->head.kind->item, bytes;
    int64_t room = channel->head.room;
    if (channel->head.size == room) {
        int64_t larger = !room ? 1 : room > channel->most / 2 ? channel->most : 2 * room;
        if (__builtin_mul_overflow((uint64_t)larger, item, &bytes)) cns_no_memory();
        char *items = cns_allocate(bytes);
        for (int64_t i = 0; i < room; i++)
            memcpy(items + i * item, cns_channel_item(channel, i), item);
        if (channel->items) cns_free(channel->items, room * item);
        channel->items = items;
        channel->first = 0;
        channel->head.room = larger;
    }
    memcpy(cns_channel_item(channel, channel->head.size++), value, item);
}

/* Takes the first value. There has to be one. */
static void cns_pop_value(cns_channel *channel, void *value) {
    memcpy(value, cns_channel_item(channel, 0), channel->head.kind->item);
    if (++channel->first == channel->head.room) channel->first = 0;
    channel->head.size--;
}

/* The task that has waited longest. It has to be told, as it does not wait any more. */
static cns_task *cns_next_waiting(cns_task *me, cns_channel *channel) {
    cns_task *task = channel->waiting;
    if (task) {
        cns_leave_channel(task);
        cns_wake_task(task);
        cns_leaves_some(me);
    }
    return task;
}

#ifdef CNS_RETURNS
/* Keeps the value that a task wants to send, or makes a place for the one that it gets, as nothing of that stays on the stack. */
static void *cns_keep(cns_task *me, const void *value, size_t size) {
    if (size > me->kept_room) {
        char *larger = realloc(me->kept, size);
        if (!larger) cns_no_memory_at_all();
        me->kept = larger;
        me->kept_room = size;
    }
    if (size) memcpy(me->kept, value, size);
    me->has_waited = true;
    return me->kept;
}
#endif

/* Whether the current task has already waited for this, and somebody else has done all that it wanted. */
static bool cns_was_done(cns_task *me, const cns_channel *channel, void *value) {
#ifdef CNS_RETURNS
    if (!me->has_waited) return false;
    me->has_waited = false;
    if (me->is_done && me->kept) memcpy(value, me->kept, channel->head.kind->item);
    return me->is_done;
#else
    return false;
#endif
}

/* Lets the others go on until one of them sends to this channel, receives from it or closes it. Gives
   whether that was all that the current task wanted from it. */
static bool cns_wait_for(cns_task *me, cns_channel *channel, void *value) {
#ifdef CNS_RETURNS
    value = cns_keep(me, value, channel->head.kind->item);
#endif
    me->channel = channel;
    me->value = value;
    me->is_done = false;
    me->after = 0;
    me->before = channel->last_waiting;
    *(me->before ? &me->before->after : &channel->waiting) = me;
    channel->last_waiting = me;
    cns_wait_for_channel();
    cns_go_on(&me->here);
    return me->is_done;
}

/* Takes the lock, and gives false if the task has to return. Then it does not have the lock. */
static bool cns_enter_step(cns_task *me) {
    if (cns_steps(&me->here, 1)) return false;
    return cns_enter(me) || !cns_leaves(me);
}

bool cns_send(cns_here *here, cns_channel *channel, void *value) {
    cns_task *me = (cns_task *)here;
    bool is_done = cns_was_done(me, channel, value);
    while (!is_done && !me->here.stopping) {
        if (!cns_enter_step(me)) return false;
        if (channel->closed) cns_channel_closed();
        if (channel->head.size < channel->most) {
            cns_push_value(channel, value);
            /* Somebody who waits to receive gets the value at once. If they only got a turn to look for
               it, they could be stopped before that, and the others would not know that it is there. */
            cns_task *receiver = cns_next_waiting(me, channel);
            if (receiver) {
                cns_pop_value(channel, receiver->value);
                receiver->is_done = true;
            }
            is_done = true;
        } else {
            is_done = cns_wait_for(me, channel, value);
        }
        cns_unlock();
    }
    return is_done;
}

bool cns_receive(cns_here *here, cns_channel *channel, void *value) {
    cns_task *me = (cns_task *)here;
    bool is_done = cns_was_done(me, channel, value), is_over = false;
    while (!is_done && !is_over && !me->here.stopping) {
        if (!cns_enter_step(me)) return false;
        if (channel->head.size) {
            cns_pop_value(channel, value);
            /* This made room for the value of somebody who waits to send. */
            cns_task *sender = cns_next_waiting(me, channel);
            if (sender) {
                cns_push_value(channel, sender->value);
                sender->is_done = true;
            }
            is_done = true;
        } else if (channel->closed) {
            is_over = true;
        } else {
            is_done = cns_wait_for(me, channel, value);
        }
        cns_unlock();
    }
    return is_done;
}

bool cns_close(cns_here *here, cns_channel *channel) {
    cns_task *me = (cns_task *)here;
    if (!cns_enter_step(me)) return true;
    channel->closed = true;
    /* They try again, and find that it is closed. */
    while (cns_next_waiting(me, channel)) {}
    cns_unlock();
    return false;
}

#endif
