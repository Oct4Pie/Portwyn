#!/usr/bin/env python3
"""Float and clustered wave reductions, cube gradients and shadow comparisons at a
chosen level give the right results in both shader compilers."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_wave_gradients",
                                {"comp": ("kk_wave_gradients.comp",)})
    for compiler in ("kk", "msc"):
        result = kk_driver.run(args, compiler, [program, program.parent / "comp.spv"],
                               PORTWYN_KK_SHADER_COMPILER=compiler)
        assert result == ("sum=0 branch=0 scan=0 cluster=0 float_cluster=0 cube=0 shadow=0\n"), (
            f"{compiler}:\n{result}")
        log = (args.output.resolve() / f"{compiler}.log").read_text(errors="replace")
        path = "msc" if compiler == "msc" else "msl"
        assert f'"path":"{path}"' in log, f"{compiler}: another compiler built the shader"
    print("KK_WAVE_GRADIENTS_OK")


if __name__ == "__main__":
    main()
