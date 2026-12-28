#!/usr/bin/env python3
"""Image copies between formats, types, mips, layers, planes and samples keep every byte."""
import kk_driver

FRAGMENT = "kk_multisample_copies.frag"
COMPUTE = "kk_multisample_copies.comp"


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--cases", type=int, default=1500)
    args = parser.parse_args()
    output = args.output
    args.output = output / "single"
    program = kk_driver.prepare(args, "kk_image_copies", {})
    for seed in (1, 2, 5):
        last = kk_driver.run(args, f"seed-{seed}", [program, seed, args.cases]).splitlines()[-1]
        assert last == f"cases={args.cases} wrong=0 overwritten=0", last
        print(f"KK_IMAGE_COPIES_OK seed={seed} {last}")

    args.output = output / "multisample"
    shaders = {"vert": ("kk_multisample_copies.vert",), "color": (FRAGMENT,),
               "float": (FRAGMENT, "-DFLOAT"), "uint": (FRAGMENT, "-DUINT"),
               "depth": (FRAGMENT, "-DDEPTH"), "read": (COMPUTE,), "read-uint": (COMPUTE, "-DUINT")}
    program = kk_driver.prepare(args, "kk_multisample_copies", shaders)
    last = kk_driver.run(args, "copies", [program, 300, *(
        program.parent / f"{name}.spv" for name in shaders)]).splitlines()[-1]
    assert last == "cases=300 wrong=0 overwritten=0", last
    print(f"KK_MULTISAMPLE_COPIES_OK {last}")


if __name__ == "__main__":
    main()
