"""Run Wine's patched D3D route scan over made-up import tables."""
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

PATCHES = Path(__file__).resolve().parents[3] / 'patches'
SERIES = ('proton/0010-wine-per-process-d3d-routes.patch',
          'proton-exp11/0047-wine-scan-each-import-once.patch',
          'proton-exp11/0057-wine-scan-imports-with-a-list.patch')
HEADER = 'dlls/ntdll/portwyn_d3d_routes.h'


class ImportScan(unittest.TestCase):
    def test_scan_finds_the_apis_and_never_ends_the_process(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in SERIES:
                diff = (PATCHES / name).read_text()
                start = re.search(r'^--- .*\n\+\+\+ b/' + re.escape(HEADER) + '$', diff, re.MULTILINE).start()
                subprocess.run(['patch', '-p1', '-s', '-F0'], cwd=root, input=diff[start:], text=True, check=True)
            source = (root / HEADER).read_text()
            scan = source[source.index('static WCHAR portwyn_route[1024];'):
                          source.index('/* Ask before changing either')]
            exe = root / 'scan'
            subprocess.run(['cc', '-std=gnu11', '-O1', '-Wall', '-Werror', '-Wno-unused-function',
                            '-Wno-unused-variable',
                            '-x', 'c', '-', '-o', exe], input=SETUP + scan + CHECK, text=True, check=True)
            for case in ('chain', 'cycle', 'wide', 'broken', 'full', 'plain'):
                with self.subTest(case=case):
                    result = subprocess.run([exe, case], capture_output=True, text=True, timeout=60)
                    self.assertEqual(result.returncode, 0, result.stderr)


SETUP = r"""
#include <assert.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wchar.h>
#define FALSE 0
#define TRUE 1
#define ARRAY_SIZE(x) (sizeof(x) / sizeof((x)[0]))
#define MESSAGE(...) fprintf(stderr, __VA_ARGS__)
#define _wcsicmp wcscasecmp
#define NT_SUCCESS(status) ((status) >= 0)
#define InitializeObjectAttributes(attr, name, flags, dir, sd) ((attr)->ObjectName = (name))
typedef int BOOL, NTSTATUS;
typedef wchar_t WCHAR;
typedef unsigned int ULONG, DWORD;
typedef uintptr_t ULONG_PTR;
typedef size_t SIZE_T;
typedef void *HANDLE;
typedef struct { unsigned short Length, MaximumLength; WCHAR *Buffer; } UNICODE_STRING;
typedef struct { UNICODE_STRING *ObjectName; } OBJECT_ATTRIBUTES;
typedef struct { int unused; } SECTION_IMAGE_INFORMATION, IO_STATUS_BLOCK;
struct file_id { int unused; };
typedef struct { struct { void *DllBase; UNICODE_STRING FullDllName; } ldr; } WINE_MODREF;
typedef struct { DWORD Name; } IMAGE_IMPORT_DESCRIPTOR;
typedef struct { struct { DWORD RvaBased; } Attributes; DWORD DllNameRVA; } IMAGE_DELAYLOAD_DESCRIPTOR;
typedef struct { struct { int Magic; DWORD ImageBase; } OptionalHeader; } IMAGE_NT_HEADERS, IMAGE_NT_HEADERS32, IMAGE_NT_HEADERS64;
enum { IMAGE_DIRECTORY_ENTRY_IMPORT, IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT, IMAGE_NT_OPTIONAL_HDR32_MAGIC,
       GENERIC_READ = 0, SYNCHRONIZE = 0, OBJ_CASE_INSENSITIVE = 0, FILE_SHARE_READ = 0, FILE_SHARE_DELETE = 0,
       FILE_SYNCHRONOUS_IO_NONALERT = 0, FILE_NON_DIRECTORY_FILE = 0, SECTION_MAP_READ = 0, PAGE_READONLY = 0,
       SEC_COMMIT = 0, ViewShare = 0, STATUS_NO_MEMORY = 0, STATUS_INVALID_IMAGE_FORMAT = 0 };

/* A fault in a scanned file, caught as Wine's __TRY does. */
static sigjmp_buf *handler;
static void fault(int signal) { if (!handler) _exit(9); siglongjmp(*handler, 1); }
#define __TRY { sigjmp_buf here, *outer = handler; if (!sigsetjmp(here, 1)) { handler = &here;
#define __EXCEPT_PAGE_FAULT handler = outer; } else { handler = outer;
#define __ENDTRY } }

struct image
{
    IMAGE_NT_HEADERS nt;
    IMAGE_IMPORT_DESCRIPTOR imports[8];
    IMAGE_DELAYLOAD_DESCRIPTOR delay[2];
    char names[8][32];
};
static struct image images[6000];
static WINE_MODREF loaded = {{&images[1]}};
static unsigned int count, opened, mapped, allocated;
static const WCHAR *default_load_path;

static void add(unsigned int from, const char *name)
{
    unsigned int i = 0;
    while (images[from].imports[i].Name) i++;
    assert(i < 7);
    strcpy(images[from].names[i], name);
    images[from].imports[i].Name = (char *)images[from].names[i] - (char *)&images[from];
}
static void add_module(unsigned int from, unsigned int to)
{
    char name[32];
    sprintf(name, "%s%u.dll", from & 1 ? "MOD" : "mod", to);
    add(from, name);
}

static void *GetProcessHeap(void) { return NULL; }
static HANDLE GetCurrentProcess(void) { return NULL; }
static void *RtlAllocateHeap(void *heap, int flags, size_t size) { allocated++; return malloc(size); }
static void RtlFreeHeap(void *heap, int flags, void *ptr) { allocated--; free(ptr); }
static void RtlInitUnicodeString(UNICODE_STRING *str, const WCHAR *text) {}
static int RtlSetEnvironmentVariable(void *env, UNICODE_STRING *key, UNICODE_STRING *data) { return 0; }
static int __wine_set_unix_env(const char *key, const char *value) { return 0; }
static void NtTerminateProcess(HANDLE process, int status) { fprintf(stderr, "ended the process\n"); exit(3); }
static void RtlFreeUnicodeString(UNICODE_STRING *str) { if (str->Buffer) RtlFreeHeap(NULL, 0, str->Buffer); }
static void NtClose(HANDLE handle) { opened--; }
static IMAGE_NT_HEADERS *RtlImageNtHeader(void *base) { return base; }
static void *RtlImageRvaToVa(IMAGE_NT_HEADERS *nt, void *base, DWORD rva, void *section)
{
    if (rva == 1) return NULL;             /* in a section without file data */
    if (rva == 2) return (void *)16;       /* past the end of the file */
    return (char *)base + rva;
}
static void *RtlImageDirectoryEntryToData(void *base, BOOL image, int entry, ULONG *size)
{
    struct image *file = base;
    *size = entry == IMAGE_DIRECTORY_ENTRY_IMPORT ? sizeof(file->imports) : sizeof(file->delay);
    return entry == IMAGE_DIRECTORY_ENTRY_IMPORT ? (void *)file->imports : (void *)file->delay;
}
static NTSTATUS find_dll_file(const WCHAR *path, const WCHAR *name, UNICODE_STRING *nt_name, WINE_MODREF **wm,
                              HANDLE *mapping, SECTION_IMAGE_INFORMATION *info, struct file_id *id,
                              BOOL *redirected, BOOL load)
{
    unsigned int i = wcstoul(name + 3, NULL, 10);
    *wm = NULL;
    if (wcsncasecmp(name, L"mod", 3) || i >= count) return -1;
    if (i == 1)  /* already loaded: only its module is returned */
    {
        *wm = &loaded;
        loaded.ldr.FullDllName.Buffer = (WCHAR *)L"mod1";
        loaded.ldr.FullDllName.Length = 4 * sizeof(WCHAR);
        return 0;
    }
    nt_name->Buffer = RtlAllocateHeap(NULL, 0, 32 * sizeof(WCHAR));
    swprintf(nt_name->Buffer, 32, L"mod%u", i);
    nt_name->Length = wcslen(nt_name->Buffer) * sizeof(WCHAR);
    *mapping = &images[i];
    opened++;
    return 0;
}
static NTSTATUS NtOpenFile(HANDLE *file, int access, OBJECT_ATTRIBUTES *attr, IO_STATUS_BLOCK *io, int share, int options)
{
    *file = &images[wcstoul(attr->ObjectName->Buffer + 3, NULL, 10)];
    opened++;
    return 0;
}
static NTSTATUS NtCreateSection(HANDLE *section, int access, void *attr, void *size, int protect, int flags, HANDLE file)
{
    *section = file;
    opened++;
    return 0;
}
static NTSTATUS NtMapViewOfSection(HANDLE section, HANDLE process, void **base, int bits, int commit, void *offset,
                                   SIZE_T *size, int inherit, int type, int protect)
{
    *base = section;
    assert(++mapped == 1);  /* one file at a time */
    return 0;
}
static void NtUnmapViewOfSection(HANDLE process, void *base) { mapped--; }
"""

CHECK = r"""
int main(int argc, char **argv)
{
    unsigned int i, expected = 4;
    BOOL incomplete = FALSE;

    signal(SIGSEGV, fault);
    signal(SIGBUS, fault);
    if (!strcmp(argv[1], "chain"))      /* D3D12 is only at the far end */
    {
        count = 1500;
        for (i = 0; i + 1 < count; i++) add_module(i, i + 1);
        add(count - 1, "D3D12.dll");
    }
    else if (!strcmp(argv[1], "cycle"))
    {
        count = 100;
        for (i = 0; i < count; i++) { add_module(i, (i + 1) % count); add_module(i, i); add_module(i, i / 2); }
        add(99, "d3d11.dll");
        images[50].delay[0].Attributes.RvaBased = 1;
        strcpy(images[50].names[7], "d3d10core.dll");
        images[50].delay[0].DllNameRVA = images[50].names[7] - (char *)&images[50];
        expected = 3;
    }
    else if (!strcmp(argv[1], "wide"))  /* each file imports up to four others */
    {
        unsigned int j;
        count = 1000;
        for (i = 0; i < count; i++)
            for (j = 1; j <= 4 && i * 4 + j < count; j++) add_module(i, i * 4 + j);
        add(777, "d3d9.dll");
        add(778, "missing.dll");
        expected = 8;
    }
    else if (!strcmp(argv[1], "broken"))  /* unreadable names don't hide the rest */
    {
        count = 5;
        for (i = 1; i < count; i++) add_module(0, i);
        images[2].imports[0].Name = 1;
        images[2].imports[1].Name = 2;
        images[3].imports[0].Name = 2;
        add(4, "d3d12.dll");
        incomplete = TRUE;
    }
    else if (!strcmp(argv[1], "full"))  /* more files than the list holds */
    {
        count = 5000;
        for (i = 0; i + 1 < count; i++) add_module(i, i + 1);
        add(100, "d3d11.dll");
        expected = 2;
        incomplete = TRUE;
    }
    else { count = 2; add_module(0, 1); expected = 0; }
    portwyn_scan_process(images);
    assert(portwyn_apis == expected);
    assert(portwyn_scan_incomplete == incomplete);
    assert(!opened && !mapped && !allocated);
    return 0;
}
"""


if __name__ == '__main__':
    unittest.main()
