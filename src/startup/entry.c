// Without PT_INTERP the kernel enters this PIE directly. Do only the kernel's
// part of loading ld.so. Leave relocation, TLS, constructors and _start to it.
#include "startup.h"
#include "sys.h"
#include <elf.h>
#include <sys/stat.h>

typedef unsigned long Word;
#define PAGE 4096UL
#define DOWN(x) ((x) & ~(PAGE - 1))
#define UP(x) DOWN((x) + PAGE - 1)

extern void _start(void) __attribute__((visibility("hidden")));
extern const Elf64_Ehdr __ehdr_start __attribute__((visibility("hidden")));

static Word load_interpreter(int fd, const Elf64_Ehdr *h, Word size) {
    if (size < sizeof *h || h->e_ident[EI_MAG0] != ELFMAG0 ||
        h->e_ident[EI_MAG1] != ELFMAG1 || h->e_ident[EI_MAG2] != ELFMAG2 ||
        h->e_ident[EI_MAG3] != ELFMAG3 || h->e_ident[EI_CLASS] != ELFCLASS64 ||
        h->e_ident[EI_DATA] != ELFDATA2LSB || h->e_ident[EI_VERSION] != EV_CURRENT ||
        !h->e_entry || h->e_machine != EM_X86_64 || h->e_version != EV_CURRENT || h->e_type != ET_DYN ||
        h->e_ehsize != sizeof *h || h->e_phentsize != sizeof(Elf64_Phdr) ||
        h->e_phoff < sizeof *h || h->e_phoff > size || h->e_phoff % _Alignof(Elf64_Phdr) ||
        h->e_phnum > (size - h->e_phoff) / sizeof(Elf64_Phdr)) return 0;

    const Elf64_Phdr *ph = (const void *)((Word)h + h->e_phoff);
    Word end = 0;
    bool executable = false;
    // Check bounds, flags and page overlap before using MAP_FIXED. ld.so's
    // first load contains the ELF header at virtual address zero.
    for (const Elf64_Phdr *p = ph; p < ph + h->e_phnum; ++p) {
        if (p->p_type != PT_LOAD) continue;
        Word v = p->p_vaddr, off = p->p_offset, align = p->p_align;
        if ((!end && (v || off || p->p_filesz < sizeof *h)) ||
            v < end || (v ^ off) % PAGE || (align && ((align & (align - 1)) || (v ^ off) % align)) ||
            off > size || p->p_filesz > size - off || p->p_filesz > p->p_memsz ||
            v > ~0UL - PAGE || p->p_memsz > ~0UL - PAGE - v ||
            !(p->p_flags & PF_R) || ((p->p_flags & PF_W) && (p->p_flags & PF_X)) ||
            (p->p_memsz > p->p_filesz && !(p->p_flags & PF_W))) return 0;
        if ((p->p_flags & PF_X) && h->e_entry >= v && h->e_entry - v < p->p_filesz)
            executable = true;
        end = UP(v + p->p_memsz);
    }
    if (!executable) return 0;
    long base = allocate(end, PROT_NONE);
    if (base <= 0) return 0;
    for (const Elf64_Phdr *p = ph; p < ph + h->e_phnum; ++p) {
        if (p->p_type != PT_LOAD || !p->p_memsz) continue;
        Word start = base + DOWN(p->p_vaddr);
        Word data = base + p->p_vaddr + p->p_filesz;
        Word anon = p->p_filesz ? UP(data) : start;
        Word limit = base + UP(p->p_vaddr + p->p_memsz);
        int prot = PROT_READ;
        if (p->p_flags & PF_X) prot |= PROT_EXEC;
        if (p->p_flags & PF_W) prot |= PROT_WRITE;
        if (anon > start && raw6(__NR_mmap, start, anon - start, prot, MAP_PRIVATE | MAP_FIXED,
                                 fd, DOWN(p->p_offset)) != (long)start) return 0;
        // Older glibc also uses the slack after _end in the last data page.
        if (prot & PROT_WRITE)
            while (data < anon) *(volatile char *)data++ = 0;
        if (limit > anon && sys3(mprotect, anon, limit - anon, prot) != 0) return 0;
    }
    return base;
}

static bool prepare_auxv(Elf64_auxv_t *aux, Word loader) {
    // GNU ld removes PT_PHDR along with PT_INTERP. lld can retain PT_PHDR.
    // Supply exactly one of each without modifying the file or its RO pages.
    const Elf64_Ehdr *h = &__ehdr_start;
    const Elf64_Phdr *ph = (const void *)((Word)h + h->e_phoff);
    Word base = h->e_type == ET_DYN ? (Word)h : 0;
    Word size = (h->e_phnum + 2) * sizeof *ph;
    long addr = allocate(size, PROT_READ | PROT_WRITE);
    if (addr <= 0) return false;
    Elf64_Phdr *copy = (void *)addr;
    unsigned count = 1;
    for (unsigned i = 0; i < h->e_phnum; i++)
        if (ph[i].p_type != PT_PHDR && ph[i].p_type != PT_INTERP)
            copy[count++] = ph[i];
    Word path = (Word)LOADER - base;
    copy[count++] = (Elf64_Phdr){PT_INTERP, PF_R, path, path, path, sizeof LOADER, sizeof LOADER, 1};
    Word length = count * sizeof *copy;
    copy[0] = (Elf64_Phdr){PT_PHDR, PF_R, h->e_phoff, addr - base, addr - base, length, length, 8};
    if (sys3(mprotect, addr, size, PROT_READ) != 0) return false;
    for (; aux->a_type; ++aux) {
        if (aux->a_type == AT_PHDR) aux->a_un.a_val = addr;
        if (aux->a_type == AT_PHNUM) aux->a_un.a_val = count;
        if (aux->a_type == AT_BASE) aux->a_un.a_val = loader;
        if (aux->a_type == AT_ENTRY) aux->a_un.a_val = (Word)&_start;
    }
    return true;
}

// Only needed for a diagnostic. Before glibc 2.33 the version was commonly
// in the ld-2.xx.so symlink target instead of a --version banner.
static const char *loader_version(const char *file, Word size, char *version) {
    char link[256];
    long n = RETRY(sys3(readlink, LOADER, link, sizeof link - 1));
    const char *p = NULL;
    if (n > 0) {
        link[n] = 0;
        const char *name = link;
        for (long i = 0; i < n; ++i)
            if (link[i] == '/') name = link + i + 1;
        p = after(name, "ld-");
        if (p && !digit(*p)) p = NULL;
    }
    for (Word i = 0; !p && i + 40 < size; ++i)
        if (file[i] == 'r') p = after(file + i, "release version ");
    if (!p || !digit(*p) || p[1] != '.' || !digit(p[2])) return NULL;
    unsigned i = 2;
    version[0] = *p;
    version[1] = '.';
    while (i < 15 && digit(p[i])) { version[i] = p[i]; ++i; }
    version[i] = 0;
    return version;
}

__attribute__((used)) Word ivnc_pre_main(Word *stack, Word rtld_fini) {
    Word argc = *stack;
    char **argv = (char **)(stack + 1), **env = argv + argc + 1;
    char **end = env;
    while (*end) ++end;
    Elf64_auxv_t *aux = (void *)(end + 1);
    bool secure = true, child = false, compact = false;
    for (Elf64_auxv_t *a = aux; a->a_type; ++a)
        if (a->a_type == AT_SECURE) secure = a->a_un.a_val != 0;
    // Linux clears rdx on exec. An explicit ld.so invocation has already
    // relocated us and supplies its finalizer there (AMD64 process ABI).
    bool probing = !secure && *env && equal(*env, "IVNC_LD_PROBE=1");
    if (rtld_fini) {
        if (probing) finish(125);
        return 0;
    }
    if (!secure) {
        for (Word i = 1; i < argc; ++i) {
            if (equal(argv[i], "--self-test")) compact = true;
            if (equal(argv[i], "--app-worker") || equal(argv[i], "--app-supervisor") ||
                equal(argv[i], "--web-app") || equal(argv[i], "--app-reaper") ||
                equal(argv[i], "--check-webkit")) child = true;
        }
    }

    struct issue issue;
    issue.kind = BAD_LOADER;
    issue.required[0] = issue.missing[0] = 0;
    int fd = open_file(LOADER);
    if (fd == -ENOENT) issue.kind = NO_LOADER;
    struct stat st;
    if (fd < 0 || RETRY(sys3(fstat, fd, &st, 0)) != 0 ||
        !S_ISREG(st.st_mode) || st.st_size <= 0)
        report(&issue, NULL, secure ? NULL : env, compact);
    long file = raw6(__NR_mmap, 0, st.st_size, PROT_READ, MAP_PRIVATE, fd, 0);
    if (file <= 0) report(&issue, NULL, secure ? NULL : env, compact);
    const Elf64_Ehdr *h = (const void *)file;
    Word base = load_interpreter(fd, h, st.st_size);
    long closed = sys3(close, fd, 0, 0);
    if (!base || !prepare_auxv(aux, base)) report(&issue, NULL, secure ? NULL : env, compact);
    Word entry = base + h->e_entry;
    if (!secure && !probing && (!child || compact) && !closed && probe(env, &issue)) {
        char version[16];
        report(&issue, loader_version((const char *)file, st.st_size, version), env, compact);
    }
    // A denied cleanup must not prevent a successful handoff.
    (void)sys3(munmap, file, st.st_size, 0);
    return entry;
}

__asm__(".text\n.hidden ivnc_pre_start\n.globl ivnc_pre_start\n"
        "ivnc_pre_start:\n"
        "xor %ebp,%ebp\n"
        "mov %rsp,%rbx\n"
        "mov %rsp,%rdi\n"
        "mov %rdx,%r12\n"
        "mov %rdx,%rsi\n"
        "and $-16,%rsp\n"
        "call ivnc_pre_main\n"
        "mov %rbx,%rsp\n"
        "test %rax,%rax\n"
        "jz 1f\n"
        "xor %edx,%edx\n"
        "jmp *%rax\n"
        "1: mov %r12,%rdx\n"
        "jmp _start\n");
