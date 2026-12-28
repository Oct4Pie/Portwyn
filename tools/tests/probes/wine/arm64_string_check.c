/* Compares include/wine/arm64_string.h with byte loops, with buffers that end
 * at an unmapped page or start after one. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include "arm64_string.h"

static unsigned int seed = 1;
static int failures;

static unsigned int rnd(void)
{
    seed = seed * 1103515245 + 12345;
    return seed >> 8;
}

static void check(int ok, const char *what, size_t len)
{
    if (!ok && failures++ < 20) printf("%s failed, length %zu\n", what, len);
}

/* Returns the end of 16 KB of memory that has unmapped pages on both sides. */
static unsigned char *guarded(void)
{
    size_t page = getpagesize();
    unsigned char *p = mmap(NULL, 3 * page, PROT_NONE, MAP_PRIVATE | MAP_ANON, -1, 0);

    if (p == MAP_FAILED || mprotect(p + page, page, PROT_READ | PROT_WRITE)) exit(2);
    return p + 2 * page;
}

static void check_overlap(void)
{
    unsigned char buf[700], want[700], old[700];

    for (int len = 0; len < 300; len++)
        for (int move = -80; move <= 80; move++)
        {
            int start = 200 + rnd() % 32;

            for (int i = 0; i < 700; i++) buf[i] = want[i] = old[i] = rnd();
            for (int i = 0; i < len; i++) want[start + move + i] = old[start + i];
            arm64_memmove(buf + start + move, buf + start, len);
            check(!memcmp(buf, want, sizeof(buf)), "memmove", len);
        }
}

static void check_memory(unsigned char *a_end, unsigned char *b_end)
{
    for (int len = 0; len < 2000; len += len < 600 ? 1 : 37)
        for (int round = 0; round < 20; round++)
        {
            int gap = round % 4 ? rnd() % 40 : 0;
            unsigned char *a = a_end - len - (round % 5 ? rnd() % 40 : 0), *b = b_end - len - gap;
            int ok = 1, i, first;

            for (i = 0; i < len; i++) a[i] = rnd() % 255;
            b[-1] = 0x5a;
            if (gap) b[len] = 0x5a;
            arm64_memmove(b, a, len);
            for (i = 0; i < len; i++) ok &= a[i] == b[i];
            check(ok && b[-1] == 0x5a && (!gap || b[len] == 0x5a), "memcpy", len);
            check(!arm64_memcmp(a, b, len), "memcmp of equal data", len);
            check(!arm64_memchr(a, 255, len), "memchr without a match", len);
            if (len)
            {
                b[rnd() % len] ^= 1 + rnd() % 255;
                for (first = 0; a[first] == b[first]; first++) {}
                check(arm64_memcmp(a, b, len) == (a[first] < b[first] ? -1 : 1), "memcmp", len);
                i = a[rnd() % len];
                for (first = 0; a[first] != i; first++) {}
                check(arm64_memchr(a, i | 0x100, len) == a + first, "memchr", len);
            }
            arm64_memset(b, 0x1c3, len);
            for (ok = 1, i = 0; i < len; i++) ok &= b[i] == 0xc3;
            check(ok && b[-1] == 0x5a && (!gap || b[len] == 0x5a), "memset", len);
        }
}

static void check_strings(char *a_end, char *b_end)
{
    for (int len = 0; len < 400; len++)
        for (int round = 0; round < 40; round++)
        {
            char *a = a_end - len - 1 - (round & 1 ? 0 : rnd() % 40);
            char *b = b_end - len - 1 - (round & 2 ? 0 : rnd() % 40);
            char *first = NULL, *last = NULL, c = round & 8 ? 0 : 1 + rnd() % 4;
            int i, limit, diff;

            a[-1] = 0;
            for (i = 0; i < len; i++) a[i] = b[i] = 1 + rnd() % (round & 4 ? 255 : 3);
            a[len] = b[len] = 0;
            check(arm64_strlen(a) == (size_t)len, "strlen", len);
            check(!arm64_strncmp(a, b, ~(size_t)0), "strcmp of equal strings", len);
            for (i = 0; i <= len; i++)
                if (a[i] == c)
                {
                    if (!first) first = a + i;
                    last = a + i;
                }
            check(arm64_strchr(a, c | 0x300) == first, "strchr", len);
            check(arm64_strrchr(a, c) == last, "strrchr", len);
            if (!len) continue;
            b[rnd() % len] = rnd();
            for (i = 0; a[i] && a[i] == b[i]; i++) {}
            diff = (unsigned char)a[i] - (unsigned char)b[i];
            limit = rnd() % (len + 2);
            check(arm64_strncmp(a, b, ~(size_t)0) == diff, "strcmp", len);
            check(arm64_strncmp(a, b, limit) == (limit > i ? diff : 0), "strncmp", len);
        }
}

static void check_page_start(char *a, char *b)
{
    for (int len = 1; len < 400; len++)
        for (int round = 0; round < 8; round++)
        {
            int from = round & 1 ? 0 : rnd() % 17, to = round & 2 ? 0 : rnd() % 17, i, same;

            for (i = 0; i < len; i++) a[from + i] = b[to + i] = 1 + rnd() % 3;
            a[from + len] = b[to + len] = 0;
            check(arm64_strlen(a + from) == (size_t)len, "strlen at a page start", len);
            check(!arm64_strncmp(a + from, b + to, ~(size_t)0), "strcmp at a page start", len);
            check(!arm64_memcmp(a + from, b + to, len), "memcmp at a page start", len);
            check(!arm64_strchr(a + from, 9), "strchr at a page start", len);
            check(!arm64_strrchr(a + from, 9), "strrchr at a page start", len);
            check(!arm64_memchr(a + from, 9, len), "memchr at a page start", len);
            arm64_memmove(b + from, b + to, len); /* overlaps, in both directions */
            for (same = 1, i = 0; i < len; i++) same &= b[from + i] == a[from + i];
            check(same, "memmove at a page start", len);
            arm64_memset(b, 7, len);
            for (same = 1, i = 0; i < len; i++) same &= b[i] == 7;
            check(same, "memset at a page start", len);
        }
}

int main(void)
{
    unsigned char *a = guarded(), *b = guarded();

    check_overlap();
    check_memory(a, b);
    check_strings((char *)a, (char *)b);
    check_page_start((char *)a - getpagesize(), (char *)b - getpagesize());
    printf("%d failures\n", failures);
    return failures != 0;
}
