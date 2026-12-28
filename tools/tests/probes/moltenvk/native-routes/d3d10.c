/* What Windows' d3d10.dll adds to DXVK's d3d10core. */
#define COBJMACROS
#include <windows.h>
#include <d3d10.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <dxgi1_4.h>

HRESULT D3D10CoreCreateDevice(IDXGIFactory *, IDXGIAdapter *, UINT, D3D_FEATURE_LEVEL, ID3D10Device **);
HRESULT CreateDXGIFactory(REFIID, void **);

HRESULT D3D10CompileShader(LPCSTR source, SIZE_T size, LPCSTR file, const D3D10_SHADER_MACRO *macros,
                           ID3D10Include *include, LPCSTR entry, LPCSTR profile, UINT flags, ID3D10Blob **code,
                           ID3D10Blob **errors) {
    return D3DCompile(source, size, file, (const void *)macros, (void *)include, entry, profile, flags, 0,
                      (void *)code, (void *)errors);
}

HRESULT D3D10CreateDeviceAndSwapChain(IDXGIAdapter *adapter, D3D10_DRIVER_TYPE type, HMODULE software, UINT flags,
                                      UINT version, DXGI_SWAP_CHAIN_DESC *desc, IDXGISwapChain **swap_chain,
                                      ID3D10Device **device) {
    IDXGIFactory *factory;
    HRESULT result = CreateDXGIFactory(&IID_IDXGIFactory, (void **)&factory);
    if (SUCCEEDED(result)) result = IDXGIFactory_EnumAdapters(factory, 0, &adapter);
    if (SUCCEEDED(result))
        result = D3D10CoreCreateDevice(factory, adapter, flags, D3D_FEATURE_LEVEL_10_0, device);
    if (SUCCEEDED(result)) result = IDXGIFactory_CreateSwapChain(factory, (IUnknown *)*device, desc, swap_chain);
    return result;
}
