#pragma once
#include <stdbool.h>
#include <stddef.h>

#define LOADER "/lib64/ld-linux-x86-64.so.2"
#define MUSL "/lib/ld-musl-x86_64.so.1"
#define DEFAULT_GLIBC "2.34"

enum problem { LIBRARIES, GLIBC, NO_LOADER, BAD_LOADER, GST, PULSE };
struct issue {
    enum problem kind;
    char missing[4096];
    char required[16];
};

static inline const char *after(const char *text, const char *prefix) {
    while (*prefix)
        if (*text++ != *prefix++) return NULL;
    return text;
}

static inline bool equal(const char *a, const char *b) {
    const char *rest = after(a, b);
    return rest && !*rest;
}

static inline bool digit(char c) { return c >= '0' && c <= '9'; }

bool probe(char **env, struct issue *issue);
bool parse_list(char *text, struct issue *issue);
bool older(const char *version, const char *minimum);
__attribute__((noreturn)) void report(const struct issue *issue, const char *glibc,
                                      char **env, bool compact);
