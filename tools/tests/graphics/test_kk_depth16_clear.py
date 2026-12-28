#!/usr/bin/env python3
"""A D16 depth clear stores the same value as a draw at that depth."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_depth16_clear", {
        "vert": ("kk_depth16_clear.vert",), "frag": ("kk_occlusion_split.frag",)})
    output = kk_driver.run(args, "clear", [program, program.parent / "vert.spv",
                                           program.parent / "frag.spv"],
                           PORTWYN_KK_SHADER_COMPILER="msc")
    print(f"KK_DEPTH16_CLEAR_OK {output.splitlines()[-1]}")


if __name__ == "__main__":
    main()
