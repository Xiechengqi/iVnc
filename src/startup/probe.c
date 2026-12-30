// Ask the system loader, including its cache, RPATH and LD_LIBRARY_PATH.
// A failed or incomplete probe is never evidence that iVnc cannot start.
#include "startup.h"
#include "sys.h"
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>
#include <time.h>

#define CAPACITY 65536

static long now_ms(void) {
    struct timespec ts;
    if (sys3(clock_gettime, CLOCK_MONOTONIC, &ts, 0) != 0) return -1;
    return ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static int capture(char **env, const char *path, bool trace, char *output, long deadline) {
    int pipe[2];
    if (RETRY(sys3(pipe2, pipe, 0, 0)) != 0) return -1;
    long pid = sys3(fork, 0, 0, 0);
    if (pid == 0) {
        if (sys3(close, pipe[0], 0, 0) || RETRY(sys3(dup2, pipe[1], 1, 0)) != 1 ||
            RETRY(sys3(dup2, pipe[1], 2, 0)) != 2 ||
            (pipe[1] > 2 && sys3(close, pipe[1], 0, 0))) finish(125);
        // Only the fork's private copy. Reuse the slots immediately before
        // envp (last argv and its terminator), regardless of environment size.
        if (trace) *--env = "LD_TRACE_LOADED_OBJECTS=1";
        *--env = "IVNC_LD_PROBE=1";
        const char *args[4];
        args[0] = LOADER;
        args[1] = trace ? path : "--list";
        args[2] = trace ? NULL : path;
        args[3] = NULL;
        sys3(execve, LOADER, args, env);
        finish(125);
    }

    long closed = sys3(close, pipe[1], 0, 0);
    int status = 0, result = -1;
    size_t used = 0;
    bool eof = false;
    struct pollfd pfd = {pipe[0], POLLIN, 0};
    while (pid > 0 && !closed && used < CAPACITY - 1) {
        long now = now_ms();
        if (now < 0 || now >= deadline) break;
        if (eof) {
            // A process may close both streams and still be running.
            long done = raw6(__NR_wait4, pid, (long)&status, WNOHANG, 0, 0, 0);
            if (done == pid) {
                pid = 0;
                if (WIFEXITED(status)) result = WEXITSTATUS(status);
                break;
            }
            if (done < 0 && done != -EINTR) {
                if (done == -ECHILD) pid = 0;
                break;
            }
            long delay = sys3(poll, NULL, 0, 1);
            if (delay < 0 && delay != -EINTR) break;
            continue;
        }
        long ready = sys3(poll, &pfd, 1, deadline - now);
        if (ready == -EINTR) continue;
        if (ready <= 0 || !(pfd.revents & (POLLIN | POLLHUP))) break;
        long n = sys3(read, pipe[0], output + used, CAPACITY - 1 - used);
        if (n == -EINTR) continue;
        if (n < 0) break;
        if (!n) eof = true;
        used += n;
    }
    if (pid > 0 && sys3(kill, pid, SIGKILL, 0) == 0)
        RETRY(raw6(__NR_wait4, pid, (long)&status, 0, 0, 0, 0));
    output[used] = 0;
    if (sys3(close, pipe[0], 0, 0)) return -1;
    return result;
}

static bool space(char c) { return c == ' ' || c == '\t'; }

bool parse_list(char *text, struct issue *issue) {
    size_t used = 0;
    issue->required[0] = 0;
    while (*text) {
        char *line = text;
        while (*text && *text != '\n') ++text;
        if (*text) *text++ = 0;
        while (space(*line)) ++line;
        const char *end = line;
        while (*end && !space(*end) && *end > ' ' && *end < 127) ++end;
        const char *p = end;
        while (space(*p)) ++p;
        if (end > line && equal(p, "=> not found")) {
            if (used + (end - line) + 1 >= sizeof issue->missing) return false;
            if (used) issue->missing[used++] = ' ';
            while (line < end) issue->missing[used++] = *line++;
            continue;
        }
        // A version error takes precedence even if some libraries are also missing.
        for (p = line; *p; ++p) {
            if (*p != 'v') continue;
            const char *v = after(p, "version `GLIBC_");
            if (!v) v = after(p, "version 'GLIBC_");
            if (!v || !digit(*v) || v[1] != '.' || !digit(v[2])) continue;
            const char *q = v + 2;
            while (digit(*q)) ++q;
            if (!after(q, "' not found") || (size_t)(q - v) >= sizeof issue->required) continue;
            if (!*issue->required || older(issue->required, v)) {
                size_t i = 0;
                while (v < q) issue->required[i++] = *v++;
                issue->required[i] = 0;
            }
        }
    }
    issue->missing[used] = 0;
    issue->kind = *issue->required ? GLIBC : LIBRARIES;
    return used || *issue->required;
}

bool probe(char **env, struct issue *issue) {
    char path[4096];
    long n = RETRY(sys3(readlink, "/proc/self/exe", path, sizeof path));
    if (n <= 0 || n >= (long)sizeof path || path[0] != '/') return false;
    path[n] = 0;
    long start = now_ms();
    if (start < 0) return false;
    long buf = allocate(CAPACITY, PROT_READ | PROT_WRITE);
    if (buf <= 0) return false;
    char *output = (void *)buf;
    int rc = capture(env, path, false, output, start + 2000);
    // glibc 2.35 --list stops at the first absent DSO (127). Its ldd
    // trace mode continues through the graph and checks symbol versions.
    if (rc == 127) rc = capture(env, path, true, output, start + 2000);
    bool missing = rc == 0 && parse_list(output, issue);
    return sys3(munmap, buf, CAPACITY, 0) == 0 && missing;
}
