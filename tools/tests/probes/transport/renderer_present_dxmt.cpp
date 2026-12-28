// Draws a present image through DXMT as Neptune's worker does: the image is the
// shared BGRA texture of npt_shared_texture.c, read back through its descriptor.
// Run by scripts/check/check-renderer-sandbox. argv: DXMT library
#include "renderer_present.h"
#include "renderer_present_dxbc.h"
#include <d3d11_4.h>
#include <dlfcn.h>

#define CHECK(call) \
   do { \
      const HRESULT hr_ = (call); \
      NEED(SUCCEEDED(hr_), "%s returned %08x", #call, (unsigned)hr_); \
   } while (0)

// npt_darwin_shared_texture in virglrenderer's npt_shared.c.
struct Shared {
   uint32_t magic, version;
   int32_t fd;
   uint32_t width, height, format, mips, layers, samples, bind, misc, cpu;
   uint64_t stride, size, offset;
};

static ID3D11Texture2D *
texture(ID3D11Device *device, UINT bind, UINT misc, const D3D11_SUBRESOURCE_DATA *data)
{
   D3D11_TEXTURE2D_DESC desc = {};
   desc.Width = WIDTH;
   desc.Height = HEIGHT;
   desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
   desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
   desc.BindFlags = bind;
   desc.MiscFlags = misc;
   ID3D11Texture2D *result = nullptr;
   CHECK(device->CreateTexture2D(&desc, data, &result));
   return result;
}

int
main(int argc, char **argv)
{
   NEED(argc == 2, "usage: %s library", argv[0]);
   void *library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
   NEED(library, "%s", dlerror());
   auto create = (PFN_D3D11_CREATE_DEVICE)dlsym(library, "D3D11CreateDevice");
   NEED(create, "no D3D11CreateDevice");
   ID3D11Device *device = nullptr;
   ID3D11DeviceContext *context = nullptr;
   CHECK(create(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION,
                &device, nullptr, &context));
   printf("PROBE driver=DXMT\n");

   const uint32_t colors[2] = {arc4random(), arc4random()};
   static uint32_t pixels[HEIGHT][WIDTH];
   for (auto &row : pixels)
      for (UINT x = 0; x < WIDTH; x++)
         row[x] = colors[x >= WIDTH / 2];
   const D3D11_SUBRESOURCE_DATA data = {pixels, sizeof(pixels[0]), 0};
   ID3D11Texture2D *back = texture(device, D3D11_BIND_SHADER_RESOURCE, 0, &data);
   // 0x40000000 is Neptune's LINEAR_EXPORT.
   ID3D11Texture2D *present = texture(device, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                                      D3D11_RESOURCE_MISC_SHARED | 0x40000000u, nullptr);

   ID3D11ShaderResourceView *source = nullptr;
   ID3D11RenderTargetView *target = nullptr;
   ID3D11VertexShader *vertex = nullptr;
   ID3D11PixelShader *pixel = nullptr;
   ID3D11Query *done = nullptr;
   const D3D11_QUERY_DESC event = {D3D11_QUERY_EVENT, 0};
   CHECK(device->CreateShaderResourceView(back, nullptr, &source));
   CHECK(device->CreateRenderTargetView(present, nullptr, &target));
   CHECK(device->CreateVertexShader(npt_present_convert_vs, sizeof(npt_present_convert_vs), nullptr, &vertex));
   CHECK(device->CreatePixelShader(npt_present_convert_ps, sizeof(npt_present_convert_ps), nullptr, &pixel));
   CHECK(device->CreateQuery(&event, &done));

   const D3D11_VIEWPORT viewport = {0, 0, WIDTH, HEIGHT, 0, 1};
   context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
   context->VSSetShader(vertex, nullptr, 0);
   context->PSSetShader(pixel, nullptr, 0);
   context->PSSetShaderResources(0, 1, &source);
   context->RSSetViewports(1, &viewport);
   context->OMSetRenderTargets(1, &target, nullptr);
   context->Draw(3, 0);
   context->End(done);
   context->Flush();
   HRESULT hr = S_FALSE;
   for (int i = 0; i < 20000 && hr == S_FALSE; i++) {
      hr = context->GetData(done, nullptr, 0, 0);
      usleep(1000);
   }
   NEED(hr == S_OK, "the draw didn't finish: %08x", (unsigned)hr);

   IDXGIResource *resource = nullptr;
   HANDLE handle = nullptr;
   CHECK(present->QueryInterface(__uuidof(IDXGIResource), (void **)&resource));
   CHECK(resource->GetSharedHandle(&handle));
   const auto *shared = (const Shared *)handle;
   NEED(shared && shared->magic == 0x58544d44u && shared->version == 2 && shared->fd >= 0,
        "bad shared texture descriptor");
   check_shared_image(shared->fd, shared->offset, shared->stride, colors[0], colors[1]);
   return 0;
}
