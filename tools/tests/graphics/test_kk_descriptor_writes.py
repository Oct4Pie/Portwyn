#!/usr/bin/env python3
"""Shaders read what was written through plain, mutable, inline and pushed buffer
descriptors, in both shader compilers."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_descriptor_writes",
                                {"comp": ("kk_descriptor_writes.comp",)})
    for compiler in ("kk", "msc"):
        result = kk_driver.run(args, compiler, [program, program.parent / "comp.spv"],
                               PORTWYN_KK_SHADER_COMPILER=compiler)
        assert result == "words=24 wrong=0\n", f"{compiler}:\n{result}"
        log = (args.output.resolve() / f"{compiler}.log").read_text(errors="replace")
        path = "msc" if compiler == "msc" else "msl"
        assert f'"path":"{path}"' in log, f"{compiler}: another compiler built the shader"
    print("KK_DESCRIPTOR_WRITES_OK")


if __name__ == "__main__":
    main()
