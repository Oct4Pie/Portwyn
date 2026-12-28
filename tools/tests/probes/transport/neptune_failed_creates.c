/* A failed CreateTexture2D names its error and description once per use, and each
 * game gets its own folder in DXMT's shader cache. */
#include "neptune/npt_common.h"

#include <stdarg.h>
#include <stdio.h>

static char last[512];
static int lines;

static void
record(const char *format, ...)
{
    va_list arguments;
    va_start(arguments, format);
    vsnprintf(last, sizeof(last), format, arguments);
    va_end(arguments);
    lines++;
}
#define npt_log record
#include "neptune/npt_context.c"
#include "neptune/npt_overrides_shared_handle.c"

static HRESULT result;

static HRESULT
create(void *self, const D3D11_TEXTURE2D_DESC *desc, const D3D11_SUBRESOURCE_DATA *data, ID3D11Texture2D **out)
{
    (void)self; (void)desc; (void)data;
    *out = NULL;
    return result;
}

#define EXPECT(ok) do { if (!(ok)) { printf("FAIL line %d: %d %s\n", __LINE__, lines, last); return 1; } } while (0)

int
main(void)
{
    D3D11_TEXTURE2D_DESC desc = { .Width = 1416, .Height = 796, .MipLevels = 1, .ArraySize = 1, .Format = 87,
                                  .SampleDesc = { 1, 0 }, .BindFlags = 40 };
    ID3D11Texture2D *texture = NULL;
    struct npt_command_ID3D11Device_CreateTexture2D args = { .pDesc = &desc, .ppTexture2D = &texture };
    EXPECT(budget_CreateTexture2D(NULL, &args, create) == 0 && lines == 0);
    result = (HRESULT)0x80004005;
    for (int i = 0; i < 3; i++)
        EXPECT(budget_CreateTexture2D(NULL, &args, create) == result && lines == 1);
    EXPECT(strstr(last, "hr=0x80004005 1416x796x1 format=87 levels=1 samples=1 usage=0 bind=0x28 cpu=0x0 misc=0x0"));
    desc.MiscFlags = 0x40000002;
    for (int i = 0; i < 3; i++)
        EXPECT(budget_CreateTexture2D(NULL, &args, create) == result && lines == 2);
    EXPECT(strstr(last, "misc=0x40000002 (shared"));

    setenv("DXMT_SHADER_CACHE_PATH", "relative", 1);
    npt_context_set_shader_cache("game.exe");
    EXPECT(!strcmp(getenv("DXMT_SHADER_CACHE_PATH"), "relative"));
    setenv("DXMT_SHADER_CACHE_PATH", "/caches/dxmt", 1);
    npt_context_set_shader_cache("../../game.exe");
    const char *path = getenv("DXMT_SHADER_CACHE_PATH");
    EXPECT(!strncmp(path, "/caches/dxmt/app-", 17) && strlen(path) == 33 && !strstr(path, ".."));
    npt_context_set_shader_cache("other.exe");
    EXPECT(strlen(getenv("DXMT_SHADER_CACHE_PATH")) == 33);
    puts("passed");
    return 0;
}
