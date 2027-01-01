// What C code for Linux often expects and musl doesn't have. All of it is weak, so a program's own version wins.

#define _GNU_SOURCE
#include <signal.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <ucontext.h>
#include <unistd.h>

// As with glibc, `main` gets the variables that are there by then, and not those from before the constructors.
int __real_main(int count, char **arguments, char **variables);
int __wrap_main(int count, char **arguments, char **variables) { (void)variables; return __real_main(count, arguments, environ); }

// Switching between stacks. The assembly below counts on these places.
#define REGISTER(n) (offsetof(ucontext_t, uc_mcontext.gregs) + 8 * (n))
_Static_assert(REGISTER(REG_R8) == 40 && REGISTER(REG_R12) == 72 && REGISTER(REG_RDI) == 104 && REGISTER(REG_RBP) == 120 && REGISTER(REG_RDX) == 136, "registers");
_Static_assert(REGISTER(REG_RCX) == 152 && REGISTER(REG_RSP) == 160 && REGISTER(REG_RIP) == 168, "registers");
_Static_assert(offsetof(ucontext_t, uc_mcontext.fpregs) == 224 && offsetof(ucontext_t, uc_sigmask) == 296, "the rest");
_Static_assert(offsetof(ucontext_t, __fpregs_mem) == 424, "floating point");

__asm__(
    ".text\n"
    ".weak getcontext, setcontext, swapcontext\n"
    ".type getcontext, @function\n.type setcontext, @function\n.type swapcontext, @function\n"

    // Saves everything that a caller may count on, as if the call had just returned. Leaves %rdi and %rsi alone.
    "save_context:\n"
    "  mov %r8, 40(%rdi)\n  mov %r9, 48(%rdi)\n  mov %r12, 72(%rdi)\n  mov %r13, 80(%rdi)\n"
    "  mov %r14, 88(%rdi)\n  mov %r15, 96(%rdi)\n  mov %rdi, 104(%rdi)\n  mov %rsi, 112(%rdi)\n"
    "  mov %rbp, 120(%rdi)\n  mov %rbx, 128(%rdi)\n  mov %rdx, 136(%rdi)\n  mov %rcx, 152(%rdi)\n"
    "  mov 8(%rsp), %rax\n  mov %rax, 168(%rdi)\n"
    "  lea 16(%rsp), %rax\n  mov %rax, 160(%rdi)\n"
    "  lea 424(%rdi), %rax\n  mov %rax, 224(%rdi)\n"
    "  fnstenv (%rax)\n  fldenv (%rax)\n  stmxcsr 24(%rax)\n"
    "  ret\n"

    // The signals that wait: sets those at %rsi, if any, and writes the old ones to %rdx, if anywhere.
    "change_mask:\n"
    "  mov $2, %edi\n  mov $8, %r10d\n  mov $14, %eax\n  syscall\n  ret\n"

    "getcontext:\n"
    "  call save_context\n"
    "  lea 296(%rdi), %rdx\n  xor %esi, %esi\n  call change_mask\n"
    "  xor %eax, %eax\n  ret\n"
    ".size getcontext, . - getcontext\n"

    "swapcontext:\n"
    "  call save_context\n"
    "  mov %rsi, %r8\n  lea 296(%rdi), %rdx\n  lea 296(%rsi), %rsi\n  call change_mask\n"
    "  mov %r8, %rdi\n  jmp load_context\n"
    ".size swapcontext, . - swapcontext\n"

    "setcontext:\n"
    "  mov %rdi, %r8\n  lea 296(%rdi), %rsi\n  xor %edx, %edx\n  call change_mask\n"
    "  mov %r8, %rdi\n"
    "load_context:\n"
    "  mov 224(%rdi), %rax\n  fldenv (%rax)\n  ldmxcsr 24(%rax)\n"
    "  mov 160(%rdi), %rsp\n  mov 168(%rdi), %rax\n  push %rax\n"
    "  mov 72(%rdi), %r12\n  mov 80(%rdi), %r13\n  mov 88(%rdi), %r14\n  mov 96(%rdi), %r15\n"
    "  mov 120(%rdi), %rbp\n  mov 128(%rdi), %rbx\n  mov 40(%rdi), %r8\n  mov 48(%rdi), %r9\n"
    "  mov 136(%rdi), %rdx\n  mov 152(%rdi), %rcx\n  mov 112(%rdi), %rsi\n  mov 104(%rdi), %rdi\n"
    "  xor %eax, %eax\n  ret\n"
    ".size setcontext, . - setcontext\n"

    // Where a function of `makecontext` returns to. %rbx has what follows it.
    "after_context:\n"
    "  mov %rbx, %rdi\n  test %rdi, %rdi\n  je 1f\n  call setcontext\n"
    "1: xor %edi, %edi\n  call exit\n  hlt\n");

extern const char after_context[] __attribute__((visibility("hidden")));

__attribute__((weak)) void makecontext(ucontext_t *context, void (*run)(void), int count, ...) {
    greg_t *registers = context->uc_mcontext.gregs;
    const int in_registers[] = {REG_RDI, REG_RSI, REG_RDX, REG_RCX, REG_R8, REG_R9};
    uintptr_t top = (uintptr_t)context->uc_stack.ss_sp + context->uc_stack.ss_size;
    top = (top - 8 * (count > 6 ? count - 6 : 0) & -16) - 8;
    uint64_t *stack = (uint64_t *)top;
    *stack++ = (uintptr_t)after_context;
    va_list all;
    va_start(all, count);
    for (int i = 0; i < count; i++) if (i < 6) registers[in_registers[i]] = va_arg(all, long); else *stack++ = va_arg(all, long);
    va_end(all);
    registers[REG_RSP] = top, registers[REG_RIP] = (uintptr_t)run, registers[REG_RBX] = (uintptr_t)context->uc_link;
}
