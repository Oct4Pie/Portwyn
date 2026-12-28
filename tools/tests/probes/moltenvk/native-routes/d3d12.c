/* Direct3D 12 on vkd3d without DXGI: the swap chain accepts each present and
 * shows nothing. The program checks the pixels it reads back. */
#define COBJMACROS
#include <windows.h>
#include <dxgi1_4.h>
#undef INTERFACE

HRESULT D3D12CreateDeviceVKD3D(void *adapter, int level, REFIID iid, void **device, int api_version);

static HRESULT query_interface(void *object, REFIID iid, void **result) { *result = object; return S_OK; }
static ULONG add_ref(void *object) { return 1; }
static HRESULT present(void *object, UINT interval, UINT flags) { return S_OK; }

static IDXGISwapChain1Vtbl swap_chain_calls = {.QueryInterface = (void *)query_interface, .AddRef = (void *)add_ref,
    .Release = (void *)add_ref, .Present = (void *)present};
static IDXGISwapChain1 swap_chain = {&swap_chain_calls};

static HRESULT create_swap_chain(void *factory, void *queue, HWND window, const void *desc, const void *fullscreen,
                                 void *output, void **result) {
    *result = &swap_chain;
    return S_OK;
}

static IDXGIFactory4Vtbl factory_calls = {.QueryInterface = (void *)query_interface, .AddRef = (void *)add_ref,
    .Release = (void *)add_ref, .CreateSwapChainForHwnd = (void *)create_swap_chain};
static IDXGIFactory4 factory = {&factory_calls};

HRESULT CreateDXGIFactory2(UINT flags, REFIID iid, void **result) { *result = &factory; return S_OK; }

HRESULT D3D12CreateDevice(void *adapter, int level, REFIID iid, void **device) {
    return D3D12CreateDeviceVKD3D(adapter, level, iid, device, 0x0112);
}
