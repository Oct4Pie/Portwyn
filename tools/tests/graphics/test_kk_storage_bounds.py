#!/usr/bin/env python3
"""Reads past the end of a storage buffer descriptor give zero."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_storage_bounds", {"comp": ("kk_storage_bounds.comp",)})
    for bounds in ("auto", "never"):
        output = kk_driver.run(args, f"converter-{bounds}", [program, program.parent / "comp.spv"],
                               PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_BOUNDS_CHECK=bounds)
        assert "\nwrong=0\n" in output, output
        log = (args.output / f"converter-{bounds}.log").read_text(errors="replace")
        assert "SHADER_COMPILER path=msc" in log, "not converted"
        print(output, end="")
    print("KK_STORAGE_BOUNDS_OK")


if __name__ == "__main__":
    main()
