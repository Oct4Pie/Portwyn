#define COBJMACROS
#define WIN32_LEAN_AND_MEAN

#include <d3d9.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <windows.h>

#include "../legacy-compat/texture_pattern.h"

enum {
    TEST_WIDTH = PORTWYN_PATTERN_TARGET,
    TEST_HEIGHT = PORTWYN_PATTERN_TARGET,
};

static int failed(const char *operation, HRESULT result)
{
    if (SUCCEEDED(result))
        return 0;

    fprintf(stderr, "%s failed: HRESULT 0x%08" PRIx32 "\n",
            operation, (uint32_t)result);
    return 1;
}

int main(void)
{
    IDirect3D9 *d3d = NULL;
    IDirect3DDevice9 *device = NULL;
    IDirect3DSurface9 *target = NULL;
    IDirect3DSurface9 *readback = NULL;
    D3DPRESENT_PARAMETERS present = {0};
    D3DLOCKED_RECT locked = {0};
    HWND window = NULL;
    HRESULT result;
    unsigned i;
    int status = 1;

    window = CreateWindowExA(0, "STATIC", "Portwyn D3D9 Smoke",
                             WS_OVERLAPPED, 0, 0, 1, 1, NULL, NULL,
                             GetModuleHandleA(NULL), NULL);
    if (!window) {
        fprintf(stderr, "CreateWindowExA failed: %lu\n", GetLastError());
        goto out;
    }

    d3d = Direct3DCreate9(D3D_SDK_VERSION);
    if (!d3d) {
        fprintf(stderr, "Direct3DCreate9 failed\n");
        goto out;
    }

    present.Windowed = TRUE;
    present.SwapEffect = D3DSWAPEFFECT_DISCARD;
    present.BackBufferFormat = D3DFMT_UNKNOWN;
    present.hDeviceWindow = window;
    result = IDirect3D9_CreateDevice(
        d3d, D3DADAPTER_DEFAULT, D3DDEVTYPE_HAL, window,
        D3DCREATE_HARDWARE_VERTEXPROCESSING | D3DCREATE_FPU_PRESERVE,
        &present, &device);
    if (failed("CreateDevice", result))
        goto out;

    result = IDirect3DDevice9_CreateRenderTarget(
        device, TEST_WIDTH, TEST_HEIGHT, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &target, NULL);
    if (failed("CreateRenderTarget", result))
        goto out;

    result = IDirect3DDevice9_CreateOffscreenPlainSurface(
        device, TEST_WIDTH, TEST_HEIGHT, D3DFMT_A8R8G8B8,
        D3DPOOL_SYSTEMMEM, &readback, NULL);
    if (failed("CreateOffscreenPlainSurface", result))
        goto out;

    result = IDirect3DDevice9_SetRenderTarget(device, 0, target);
    if (failed("SetRenderTarget", result))
        goto out;

    for (i = 0; i < 4; ++i) {
        const uint8_t *color = portwyn_pattern[i / 2][i % 2];
        const D3DRECT quarter = {
            (LONG)(i % 2) * TEST_WIDTH / 2, (LONG)(i / 2) * TEST_HEIGHT / 2,
            (LONG)(i % 2 + 1) * TEST_WIDTH / 2, (LONG)(i / 2 + 1) * TEST_HEIGHT / 2,
        };
        result = IDirect3DDevice9_Clear(device, 1, &quarter, D3DCLEAR_TARGET,
                                        D3DCOLOR_ARGB(color[3], color[0], color[1], color[2]), 1.0f, 0);
        if (failed("Clear", result))
            goto out;
    }

    result = IDirect3DDevice9_GetRenderTargetData(device, target, readback);
    if (failed("GetRenderTargetData", result))
        goto out;

    result = IDirect3DSurface9_LockRect(readback, &locked, NULL, D3DLOCK_READONLY);
    if (failed("LockRect", result))
        goto out;

    if (portwyn_check_pattern("PORTWYN_D3D9_TEXTURE_READBACK_OK", locked.pBits, locked.Pitch, 1))
        status = 0;
    IDirect3DSurface9_UnlockRect(readback);

out:
    if (readback)
        IDirect3DSurface9_Release(readback);
    if (target)
        IDirect3DSurface9_Release(target);
    if (device)
        IDirect3DDevice9_Release(device);
    if (d3d)
        IDirect3D9_Release(d3d);
    if (window)
        DestroyWindow(window);
    return status;
}
