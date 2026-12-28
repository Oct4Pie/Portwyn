#!/usr/bin/env python3
"""Draws and clears whose compute work restarts the render pass keep their state."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_pass_restart", {
        "vert": ("kk_pass_restart.vert",), "frag": ("kk_pass_restart.frag",)})
    for compiler in ("kk", "msc"):
        last = kk_driver.run(args, compiler, [program, program.parent / "vert.spv",
                                              program.parent / "frag.spv"],
                             PORTWYN_KK_SHADER_COMPILER=compiler).splitlines()[-1]
        assert last.endswith("wrong=0"), (compiler, last)
        print(f"KK_PASS_RESTART_OK {compiler} {last}")


if __name__ == "__main__":
    main()
