// Linux x86-64. Even errno, the GOT and TLS are unavailable until ld.so runs.
#pragma once
#include <asm/unistd.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/mman.h>

static inline long raw6(long nr, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result)
                     : "a"(nr), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return result;
}

#define sys3(name, a, b, c) raw6(__NR_##name, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define RETRY(expr) ({ long rc; do { rc = (expr); } while (rc == -EINTR); rc; })

static inline long open_file(const char *name) {
    return RETRY(raw6(__NR_openat, AT_FDCWD, (long)name, O_RDONLY | O_CLOEXEC | O_NONBLOCK, 0, 0, 0));
}

static inline long allocate(unsigned long size, int prot) {
    return raw6(__NR_mmap, 0, size, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
}

__attribute__((noreturn)) static inline void finish(int code) {
    sys3(exit_group, code, 0, 0);
    __builtin_trap();
}
