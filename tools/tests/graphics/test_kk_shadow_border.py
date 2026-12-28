#!/usr/bin/env python3
"""Shadow samplers compare with the border color they were made with."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_shadow_border", {"comp": ("kk_shadow_border.comp",)})
    for compiler in ("kk", "msc"):
        output = kk_driver.run(args, compiler, [program, program.parent / "comp.spv"],
                               PORTWYN_KK_SHADER_COMPILER=compiler,
                               MESA_KK_EXPERIMENTAL="custom_border")
        assert output == "comparisons=80 wrong=0\n", f"{compiler}:\n{output}"
    print("KK_SHADOW_BORDER_OK")


if __name__ == "__main__":
    main()
