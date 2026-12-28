#!/usr/bin/env python3
"""Shaders get the residency of sparse images, also of those that shaders write."""
import kk_driver

R16_UINT, R16G16B16A16_UINT, R32_UINT = 74, 95, 98
IMAGES = [  # storage and sampled usage last. Older drivers hang the GPU on small images.
    ("r16ui", R16_UINT, 2, 512, 256, 1, 0),
    ("fetch", R16_UINT, 2, 512, 256, 1, 1),
    ("rgba16ui", R16G16B16A16_UINT, 8, 503, 137, 1, 0),
    ("r32ui", R32_UINT, 4, 503, 137, 1, 0),
    ("fetch", R32_UINT, 4, 11, 37, 0, 1),
    ("fetch", R32_UINT, 4, 11, 37, 1, 1),
    ("r32ui", R32_UINT, 4, 64, 64, 1, 0),
    ("fetch", R16_UINT, 2, 128, 128, 1, 1),
    ("r16ui", R16_UINT, 2, 11, 37, 1, 0),
]


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    source = "kk_sparse_residency.comp"
    shaders = {"fetch": (source,)}
    for name in {image[0] for image in IMAGES} - {"fetch"}:
        shaders[name] = (source, "-DSTORAGE", f"-DFORMAT={name}")
    program = kk_driver.prepare(args, "kk_sparse_residency", shaders)
    output = kk_driver.run(args, "updates", [program])
    assert output == "updated\n", output
    for name, *image in IMAGES:
        output = kk_driver.run(args, "-".join(map(str, [name, *image])),
                               [program, args.output.resolve() / f"{name}.spv", *image],
                               timeout=60)
        assert output == "wrong=0\n", output
    print("KK_SPARSE_RESIDENCY_OK")


if __name__ == "__main__":
    main()
