#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int swap_and_open(const char *symbol, const char *path, int flags, mode_t mode) {
    const char *source = getenv("WEFTON_TEST_CHECK_FIFO");
    const char *target = getenv("WEFTON_TEST_CHECK_PACKAGE");
    const char *leaf = strrchr(path, '/');
    if (source && target && leaf && strcmp(leaf, "/package.json") == 0
        && (flags & O_ACCMODE) == O_RDONLY) {
        rename(source, target);
    }
    int (*next)(const char *, int, ...) = dlsym(RTLD_NEXT, symbol);
    return next(path, flags, mode);
}

#define HOOK(symbol) \
    int symbol(const char *path, int flags, ...) { \
        mode_t mode = 0; \
        if ((flags & O_CREAT) || (flags & O_TMPFILE) == O_TMPFILE) { \
            va_list args; \
            va_start(args, flags); \
            mode = va_arg(args, mode_t); \
            va_end(args); \
        } \
        return swap_and_open(#symbol, path, flags, mode); \
    }
HOOK(open)
HOOK(open64)
