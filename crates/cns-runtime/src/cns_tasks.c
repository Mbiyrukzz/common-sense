/* Tasks in native programs: their stacks, changing from one to another, stopping them, and
   Channels. `tasks.rs` decides who is next, with the same code as the VM.

   This is there once in each program, and those without tasks do not use it. */

#include "cns.h"

#if defined(__x86_64__) || defined(__aarch64__)

#ifdef CNS_BARE
/* These are in `cns_bare.c`. */
char *cns_take_stacks(size_t size);
void cns_give_back_pages(char *at, size_t size);
/* Whether there is memory at this address. */
bool cns_has_page(uint64_t address);
#else
#ifndef _DEFAULT_SOURCE
#define _DEFAULT_SOURCE
#endif
#include <sys/mman.h>
#endif

/* What `tasks.rs` has. A function that says that a task must wait has also noted what for, so another
   one has to get its turn then. */

void cns_first_task(cns_task *main, int64_t most);
/* The current task goes on after the others. */
void cns_put_off(int64_t needs);
/* Whether there is no room for another task, which needs this much memory. */
bool cns_must_wait_for_room(size_t needs);
void cns_add_task(cns_task *task, int64_t *turn);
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
   took too long. They have to be cleaned up before asking again. */
cns_task *cns_next_task(int64_t *turn, void (*stopped)(cns_task *));
void cns_wait_for_task(const cns_task *task);
bool cns_must_wait_for_time(int64_t duration);
bool cns_must_wait_for_task(const cns_task *task, int64_t duration);
void cns_forget_alarm(void);
void cns_wait_for_channel(void);
void cns_wake_task(const cns_task *task);
_Noreturn void cns_too_many_tasks(void);
_Noreturn void cns_no_such_size(int64_t size);
_Noreturn void cns_channel_closed(void);

/* Without other tasks, a turn does not have to end. */
int64_t cns_turn = INT64_MAX;
bool cns_stopping;

static cns_task cns_main;
static cns_task *cns_current = &cns_main;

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
    /* How much shows whether a stack was used below what is kept. */
    CNS_LOOK = 4 << 10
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
#ifdef CNS_BARE
        cns_new_stacks = cns_take_stacks(size);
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

static char *cns_take_stack(void) {
    char *stack = cns_find_stack();
#ifdef CNS_WATCH
    /* Whoever needs more than it should does not get to the next one. */
    mprotect(stack, CNS_PAGE, PROT_NONE);
    mprotect(stack + CNS_PAGE, cns_stack_size - CNS_PAGE, PROT_READ | PROT_WRITE);
#endif
    return stack;
}

/* Whether a task needed more than what is kept. Calls that go further down leave something in what comes
   after that, such as where to return to. Before, there were only zeros. */
static bool cns_was_deep(const char *stack) {
    const char *below = stack + cns_stack_size - CNS_KEPT - CNS_LOOK;
#ifdef CNS_BARE
    /* Looking there would need memory. */
    if (!cns_has_page((uintptr_t)below)) return false;
#endif
    return *below || memcmp(below, below + 1, CNS_LOOK - 1);
}

/* Gives the memory of the first bytes of a stack back to the system. After that, there are zeros. */
static void cns_give_back_memory(char *stack, size_t size) {
#if defined(CNS_BARE)
    cns_give_back_pages(stack, size);
#elif defined(__linux__)
    madvise(stack, size, MADV_DONTNEED);
#else
    /* Elsewhere, that does not have to give anything back, or can leave what was there. */
    mmap(stack, size, PROT_READ | PROT_WRITE, MAP_FIXED | MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
#endif
}

static void cns_give_back_stack(char *stack) {
    if (cns_warm_count != CNS_WARM) {
        if (cns_was_deep(stack)) cns_give_back_memory(stack, cns_stack_size - CNS_KEPT);
        cns_warm[cns_warm_count++] = stack;
        return;
    }
    if (cns_cold_count == cns_cold_room) {
        size_t room = cns_cold_room ? 2 * cns_cold_room : CNS_STACKS;
        char **larger = realloc(cns_cold, room * sizeof(char *));
        /* Then its memory is lost, but nothing else. */
        if (!larger) return;
        cns_cold = larger;
        cns_cold_room = room;
    }
    cns_give_back_memory(stack, cns_stack_size);
#ifdef CNS_WATCH
    /* Nor does anybody who still thinks that the task is there. */
    mprotect(stack, cns_stack_size, PROT_NONE);
#endif
    cns_cold[cns_cold_count++] = stack;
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

#ifdef __x86_64__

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

/* Prepares a stack such that `cns_switch` to it calls `start`. */
static void *cns_prepare_stack(char *top, void (*start)(void)) {
    void **stack = (void **)((uintptr_t)top & ~(uintptr_t)15);
    /* Where a call would leave the address to return to. */
    *--stack = 0;
    *--stack = (void *)start;
    for (int i = 0; i < 6; i++) *--stack = 0;
    return stack;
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

/* Prepares a stack such that `cns_switch` to it calls `start`. */
static void *cns_prepare_stack(char *top, void (*start)(void)) {
    void **stack = (void **)((uintptr_t)top & ~(uintptr_t)15) - 20;
    for (int i = 0; i < 20; i++) stack[i] = 0;
    stack[0] = (void *)start;
    stack[11] = (void *)cns_begin;
    return stack;
}

#endif

/* A task that has ended while it still was on its stack. */
static cns_task *cns_ended;

static char *cns_stack_of(cns_task *task) {
    return task->limit - cns_reserve;
}

static void cns_free_task(cns_task *task) {
#ifdef CNS_WATCH
    cns_objects--;
#endif
    cns_give_back_stack(cns_stack_of(task));
}

/* To be called on each stack that somebody has changed to. */
static void cns_arrived(void) {
    if (cns_ended) {
        cns_free_task(cns_ended);
        cns_ended = 0;
    }
}

/* Returns when somebody changes back. */
static void cns_change_to(cns_task *next) {
    cns_task *me = cns_current;
    if (next == me) return;
    me->top = cns_top;
    me->limit = cns_limit;
    cns_top = next->top;
    cns_limit = next->limit;
    cns_current = next;
    cns_switch(&me->stack, next->stack);
    cns_arrived();
}

/* Stopping. */

/* Who stops others at the moment, and who has to be stopped. */
static cns_task *cns_stopper;
static cns_task *cns_to_stop, **cns_last_to_stop = &cns_to_stop;
/* Whether the current task was stopped, or has ended. Then nobody can change back to it. */
static bool cns_is_over;

static void cns_leave_channel(cns_task *task) {
    cns_channel *channel = task->channel;
    *(task->before ? &task->before->after : &channel->waiting) = task->after;
    *(task->after ? &task->after->before : &channel->last_waiting) = task->before;
    task->channel = 0;
}

/* It is no longer there for anybody. */
static void cns_stopped(cns_task *task) {
    if (task->handle) task->handle->task = 0;
    task->handle = 0;
    if (task->channel) cns_leave_channel(task);
    if (task == cns_current) {
        cns_is_over = true;
        return;
    }
    task->after = 0;
    *cns_last_to_stop = task;
    cns_last_to_stop = &task->after;
}

/* Lets each of them free what it holds. */
static void cns_clean_up(void) {
    cns_task *task = cns_to_stop;
    cns_to_stop = 0;
    cns_last_to_stop = &cns_to_stop;
    cns_stopper = cns_current;
    while (task) {
        cns_task *next = task->after;
        cns_stopping = true;
        cns_change_to(task);
        cns_stopping = false;
        cns_free_task(task);
        task = next;
    }
    cns_stopper = 0;
}

/* The task that has its turn now. Gives 0 if the current one was stopped meanwhile. */
static cns_task *cns_find_next(void) {
    cns_task *next;
    while (!(next = cns_next_task(&cns_turn, cns_stopped))) {
        cns_clean_up();
        if (cns_is_over) return 0;
    }
    return next;
}

bool cns_go_on(void) {
    if (cns_in_c) cns_waits_in_c();
    /* For the report, if all of them wait. */
    cns_current->top = cns_top;
    cns_task *next = cns_find_next();
    if (next) {
        cns_change_to(next);
    } else {
        cns_stopping = true;
    }
    return cns_stopping;
}

bool cns_end_turn(int64_t needs) {
    /* The turn ends once C is done. */
    if (cns_in_c) return false;
    cns_put_off(needs);
    /* Then the turn is still that of the task that stops this one. */
    if (cns_go_on()) return true;
    cns_turn -= needs;
    return false;
}

void cns_start_tasks(int64_t most, size_t stack) {
#ifdef CNS_WATCH
    /* Simulated databases are on the stack of whoever uses them. The real ones have their own. */
    if (stack < 4 << 20) stack = 4 << 20;
#endif
    cns_stack_size = stack;
    cns_reserve = stack / 4;
    cns_first_task(&cns_main, most);
}

/* What a task does, on its own stack. */
static void cns_run_task(void) {
    cns_arrived();
    cns_task *me = cns_current;
    if (cns_fails(me->run, me)) {
        /* Its calls are gone, but nobody else knows yet. */
        cns_top = &me->origin;
        cns_give_up(cns_stopped);
        cns_clean_up();
    } else if (!cns_stopping) {
        if (me->handle) me->handle->task = 0;
        cns_end_task();
    } else if (cns_stopper) {
        cns_change_to(cns_stopper);
    }
    /* It has ended, so it can no longer be stopped. */
    cns_stopping = false;
    cns_is_over = false;
    cns_task *next = cns_find_next();
    cns_ended = me;
    cns_change_to(next);
    abort();
}

void cns_open_scope(void) {
    cns_open_limited(INT64_MAX);
}

bool cns_join_scope(void) {
    while (cns_must_join())
        if (cns_go_on()) return true;
    return false;
}

void cns_cancel_scope(void) {
    cns_close_scope(cns_stopped);
    cns_clean_up();
}

void cns_cancel(cns_handle *handle) {
    if (!handle->task) return;
    cns_stop_task(handle->task, cns_stopped);
    cns_clean_up();
}

/* Starting. */

cns_task *cns_spawn(const cns_kind *kind, size_t args, void (*run)(cns_task *)) {
    /* They are on the stack too, and the function needs a copy of them. */
    if (args > (cns_stack_size - cns_reserve) / 4) cns_too_deep();
    size_t size = sizeof(cns_handle) + kind->item;
    do {
        if (cns_steps(1)) return 0;
    } while (cns_must_wait_for_room(size + CNS_OBJECT) && !cns_go_on());
    if (cns_stopping) return 0;
    char *stack = cns_take_stack();
    cns_handle *handle = cns_allocate(size);
    cns_task *task = (cns_task *)(stack + cns_stack_size) - 1;
    *handle = (cns_handle){.head = {.refs = 1, .room = 1, .kind = kind}, .task = task};
    char *start = (char *)((uintptr_t)((char *)task - args) & ~(uintptr_t)15);
    *task = (cns_task){.limit = stack + cns_reserve,
                       .stack = cns_prepare_stack(start, cns_run_task),
                       .run = run,
                       .args = start,
                       .handle = handle,
                       .origin = *cns_top};
    task->origin.at |= CNS_STARTED;
    task->top = &task->origin;
#ifdef CNS_WATCH
    cns_objects++;
#endif
    cns_add_task(task, &cns_turn);
    return task;
}

void *cns_results(cns_task *task) {
    if (!task->handle) return 0;
    task->handle->head.size = 1;
    return task->handle + 1;
}

/* Waiting. */

bool cns_wait(cns_handle *handle) {
    while (!handle->head.size) {
        cns_wait_for_task(handle->task);
        if (cns_go_on()) return true;
    }
    return false;
}

bool cns_wait_at_most(cns_handle *handle, int64_t duration, bool *is_done) {
    while (!handle->head.size) {
        if (!cns_must_wait_for_task(handle->task, duration)) {
            *is_done = false;
            return false;
        }
        if (cns_go_on()) return true;
    }
    cns_forget_alarm();
    *is_done = true;
    return false;
}

bool cns_sleep(int64_t duration) {
    while (cns_must_wait_for_time(duration))
        if (cns_go_on()) return true;
    return false;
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
        if (__builtin_mul_overflow((size_t)larger, item, &bytes)) cns_no_memory();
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
static cns_task *cns_next_waiting(cns_channel *channel) {
    cns_task *task = channel->waiting;
    if (task) {
        cns_leave_channel(task);
        cns_wake_task(task);
    }
    return task;
}

/* Lets the others go on until one of them sends to this channel, receives from it or closes it. Gives
   whether that was all that the current task wanted from it. */
static bool cns_wait_for(cns_channel *channel, void *value) {
    cns_task *me = cns_current;
    me->channel = channel;
    me->value = value;
    me->is_done = false;
    me->after = 0;
    me->before = channel->last_waiting;
    *(me->before ? &me->before->after : &channel->waiting) = me;
    channel->last_waiting = me;
    cns_wait_for_channel();
    cns_go_on();
    return me->is_done;
}

bool cns_send(cns_channel *channel, void *value) {
    do {
        if (cns_steps(1)) return false;
        if (channel->closed) cns_channel_closed();
        if (channel->head.size < channel->most) {
            cns_push_value(channel, value);
            /* Somebody who waits to receive gets the value at once. If they only got a turn to look for
               it, they could be stopped before that, and the others would not know that it is there. */
            cns_task *receiver = cns_next_waiting(channel);
            if (receiver) {
                cns_pop_value(channel, receiver->value);
                receiver->is_done = true;
            }
            return true;
        }
        if (cns_wait_for(channel, value)) return true;
    } while (!cns_stopping);
    return false;
}

bool cns_receive(cns_channel *channel, void *value) {
    do {
        if (cns_steps(1)) return false;
        if (channel->head.size) {
            cns_pop_value(channel, value);
            /* This made room for the value of somebody who waits to send. */
            cns_task *sender = cns_next_waiting(channel);
            if (sender) {
                cns_push_value(channel, sender->value);
                sender->is_done = true;
            }
            return true;
        }
        if (channel->closed) return false;
        if (cns_wait_for(channel, value)) return true;
    } while (!cns_stopping);
    return false;
}

bool cns_close(cns_channel *channel) {
    if (cns_steps(1)) return true;
    channel->closed = true;
    /* They try again, and find that it is closed. */
    while (cns_next_waiting(channel)) {}
    return false;
}

#endif
