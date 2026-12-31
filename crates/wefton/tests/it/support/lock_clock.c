#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static atomic_int contended;
static atomic_int clock_used;

int flock(int fd, int operation) {
    int result = (int)syscall(SYS_flock, fd, operation);
    int saved_errno = errno;
    if (result == -1 && saved_errno == EWOULDBLOCK && (operation & LOCK_NB)) {
        const char *target = getenv("WEFTON_TEST_CLOCK_LOCK");
        const char *marker = getenv("WEFTON_TEST_CLOCK_MARKER");
        char link[64], actual[4096];
        snprintf(link, sizeof(link), "/proc/self/fd/%d", fd);
        ssize_t length = readlink(link, actual, sizeof(actual) - 1);
        if (target && marker && length >= 0) {
            actual[length] = '\0';
            if (strcmp(actual, target) == 0) {
                atomic_store(&contended, 1);
                int mark = open(marker, O_CREAT | O_WRONLY | O_CLOEXEC, 0600);
                if (mark >= 0) close(mark);
            }
        }
    }
    errno = saved_errno;
    return result;
}

int clock_gettime(clockid_t clock, struct timespec *value) {
    int result = (int)syscall(SYS_clock_gettime, clock, value);
    if (result == 0 && clock == CLOCK_MONOTONIC && atomic_load(&contended)) {
        const char *jump = getenv("WEFTON_TEST_CLOCK_JUMP");
        if (jump) {
            value->tv_sec += (time_t)strtoll(jump, NULL, 10);
            if (!atomic_exchange(&clock_used, 1)) {
                const char *marker = getenv("WEFTON_TEST_CLOCK_USED");
                if (marker) {
                    int mark = open(marker, O_CREAT | O_WRONLY | O_CLOEXEC, 0600);
                    if (mark >= 0) close(mark);
                }
            }
        }
    }
    return result;
}
