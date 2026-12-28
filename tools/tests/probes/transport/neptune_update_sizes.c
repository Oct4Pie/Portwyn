/* Checks which UpdateSubresource payloads and map sizes the Neptune host accepts. */
#include "neptune/npt_resource.c"

static D3D11_RESOURCE_DIMENSION dimension;
static D3D11_BUFFER_DESC buffer;
static D3D11_TEXTURE2D_DESC texture2d;
static D3D11_TEXTURE3D_DESC texture3d;
static int failures;

static void get_type(void *self, D3D11_RESOURCE_DIMENSION *out)
{
    (void)self;
    *out = dimension;
}
static void get_desc(void *self, void *out)
{
    (void)self;
    if (dimension == D3D11_RESOURCE_DIMENSION_BUFFER)
        memcpy(out, &buffer, sizeof(buffer));
    else if (dimension == D3D11_RESOURCE_DIMENSION_TEXTURE2D)
        memcpy(out, &texture2d, sizeof(texture2d));
    else
        memcpy(out, &texture3d, sizeof(texture3d));
}

static const void *vtable[32];
static const void *const *object = vtable;

static void check(const char *name, bool got, bool want)
{
    if (got != want) {
        printf("FAIL %s: %d\n", name, got);
        failures++;
    }
}

int main(void)
{
    vtable[NPT_VTBL_ID3D11Resource_GetType] = get_type;
    vtable[NPT_VTBL_ID3D11Texture2D_GetDesc] = get_desc;
    vtable[NPT_VTBL_ID3D11Texture3D_GetDesc] = get_desc;
    vtable[NPT_VTBL_ID3D11Buffer_GetDesc] = get_desc;
    void *resource = &object;
    const D3D11_MAPPED_SUBRESOURCE mapped = {.RowPitch = 256, .DepthPitch = 4096};

    dimension = D3D11_RESOURCE_DIMENSION_BUFFER;
    buffer.ByteWidth = 1024;
    const D3D11_BOX part = {16, 0, 0, 48, 1, 1};
    const D3D11_BOX empty = {48, 0, 0, 16, 1, 1};
    check("buffer", npt_d3d11_update_fits(resource, 0, NULL, 0, 0, 1024), true);
    check("buffer short", npt_d3d11_update_fits(resource, 0, NULL, 0, 0, 1023), false);
    check("buffer part", npt_d3d11_update_fits(resource, 0, &part, 0, 0, 32), true);
    check("buffer reversed", npt_d3d11_update_fits(resource, 0, &empty, 0, 0, 1024), false);
    check("buffer subresource", npt_d3d11_update_fits(resource, 1, NULL, 0, 0, 1024), false);
    check("buffer map", npt_d3d11_mapped_size(resource, 0, &mapped) == 1024, true);

    dimension = D3D11_RESOURCE_DIMENSION_TEXTURE2D;
    texture2d = (D3D11_TEXTURE2D_DESC){.Width = 64, .Height = 64, .MipLevels = 7, .ArraySize = 2,
                                       .Format = 28};
    check("rgba8", npt_d3d11_update_fits(resource, 0, NULL, 256, 0, 16384), true);
    check("rgba8 short", npt_d3d11_update_fits(resource, 0, NULL, 256, 0, 16383), false);
    check("rgba8 wide rows", npt_d3d11_update_fits(resource, 0, NULL, 0x80000000u, 0, 16384), false);
    check("last subresource", npt_d3d11_update_fits(resource, 13, NULL, 4, 0, 4), true);
    check("past the last", npt_d3d11_update_fits(resource, 14, NULL, 4, 0, 1 << 20), false);
    check("empty rows", npt_d3d11_update_fits(resource, 0, &(D3D11_BOX){0, 8, 0, 4, 8, 1}, 256, 0, 16384), false);
    check("padded rows", npt_d3d11_update_fits(resource, 0, NULL, 1024, 0, 63 * 1024 + 256), true);
    check("padded rows short", npt_d3d11_update_fits(resource, 0, NULL, 1024, 0, 63 * 1024 + 255), false);
    /* The guest sends one row without its padding. */
    check("one row", npt_d3d11_update_fits(resource, 6, NULL, 256, 0, 4), true);
    check("one row short", npt_d3d11_update_fits(resource, 6, NULL, 256, 0, 3), false);
    check("huge box", npt_d3d11_update_fits(resource, 0, &(D3D11_BOX){0, 0, 0, 0xffffffffu, 0xffffffffu, 1},
                                            0xffffffffu, 0, 0xffffffffu), false);
    texture2d.Format = 2; /* 16 bytes a texel: rows * row size passes 64 bits */
    check("huge texels", npt_d3d11_update_fits(resource, 0, &(D3D11_BOX){0, 0, 0, 0x10000001u, 0xffffffffu, 1},
                                               1, 0, 0xffffffffu), false);
    texture2d.Format = 71; /* BC1 */
    check("bc1", npt_d3d11_update_fits(resource, 0, NULL, 128, 0, 2048), true);
    check("bc1 short", npt_d3d11_update_fits(resource, 0, NULL, 128, 0, 2047), false);
    check("bc1 padded", npt_d3d11_update_fits(resource, 0, NULL, 256, 0, 15 * 256 + 128), true);
    check("bc1 padded short", npt_d3d11_update_fits(resource, 0, NULL, 256, 0, 15 * 256 + 127), false);
    check("bc1 one block row", npt_d3d11_update_fits(resource, 4, NULL, 256, 0, 8), true);
    check("bc1 one block row short", npt_d3d11_update_fits(resource, 4, NULL, 256, 0, 7), false);
    check("bc1 1x1 mip", npt_d3d11_update_fits(resource, 6, NULL, 8, 0, 8), true);

    dimension = D3D11_RESOURCE_DIMENSION_TEXTURE3D;
    texture3d = (D3D11_TEXTURE3D_DESC){.Width = 16, .Height = 16, .Depth = 4, .MipLevels = 1,
                                       .Format = 28};
    check("volume", npt_d3d11_update_fits(resource, 0, NULL, 64, 1024, 4096), true);
    check("volume short", npt_d3d11_update_fits(resource, 0, NULL, 64, 1024, 4095), false);
    check("volume padded", npt_d3d11_update_fits(resource, 0, NULL, 256, 4096, 3 * 4096 + 15 * 256 + 64), true);
    check("volume padded short", npt_d3d11_update_fits(resource, 0, NULL, 256, 4096, 3 * 4096 + 15 * 256 + 63),
          false);
    check("volume one row", npt_d3d11_update_fits(resource, 0, &(D3D11_BOX){0, 0, 0, 1, 1, 2}, 256, 1024, 1028),
          true);
    check("volume one row short", npt_d3d11_update_fits(resource, 0, &(D3D11_BOX){0, 0, 0, 1, 1, 2}, 256, 1024,
                                                        1027), false);
    check("volume map", npt_d3d11_mapped_size(resource, 0, &mapped) == 16384, true);

    if (!failures)
        puts("Neptune update and map sizes passed");
    return failures != 0;
}
