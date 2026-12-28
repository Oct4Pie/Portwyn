#!/usr/bin/env python3
"""Unaligned indirect list draws give the same picture and occlusion counts with
the index clamp and with the compute unroll, in both shader compilers. Only a
primitive across the end of the index buffer stops the clamp."""
import json
import re

import kk_driver


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--cases", type=int, default=40)
    args = parser.parse_args()
    program = kk_driver.prepare(args, "kk_index_clamp", {
        "vert": ("kk_index_clamp.vert",), "frag": ("kk_index_clamp.frag",)})
    shaders = [program.parent / "vert.spv", program.parent / "frag.spv"]
    switches = {"clamp": {"PORTWYN_KK_INDEX_CLAMP": "1"},
                "unroll": {"PORTWYN_KK_INDEX_CLAMP": "0"},
                "other-app": {"PORTWYN_KK_INDEX_CLAMP_APPS": "0000000000000000=0"}}
    for compiler in ("kk", "msc"):
        for samples in (1, 4):
            clamped, unrolled, chosen = (
                kk_driver.run(args, f"{compiler}-{samples}-{tag}",
                              [program, 0, args.cases, samples, *shaders],
                              PORTWYN_KK_SHADER_COMPILER=compiler, **settings)
                for tag, settings in switches.items())
            assert clamped == unrolled == chosen, (compiler, samples)
            assert clamped.count("case ") == args.cases * 3, (compiler, samples)
            lit = sum(int(n) > 200 for n in re.findall(r"lit (\d+)", clamped))
            assert lit > args.cases * 3 * 0.9, (compiler, samples, lit)
            past, crossing = map(
                int, re.search(r"past_range=(\d+) straddling=(\d+)", clamped).groups())
            assert past and crossing, (compiler, samples)

        pictures = {}
        for tag in ("clamp", "unroll"):
            name = f"{compiler}-stop-{tag}"
            pictures[tag] = kk_driver.run(args, name, [program, "stop", 1, *shaders],
                                          PORTWYN_KK_SHADER_COMPILER=compiler,
                                          PORTWYN_KK_ENCODER_STATS="1", **switches[tag])
            counters = re.findall(r"PORTWYN_KK_ENCODERS:(.*)",
                                  (args.output.resolve() / f"{name}.log").read_text())
            clamps = sum(json.loads(line)["index_clamp"] for line in counters)
            # Two draws in each command buffer up to the one with the crossing primitive.
            assert clamps == (10 if tag == "clamp" else 0), (compiler, tag, clamps)
        assert pictures["clamp"] == pictures["unroll"], compiler
    print(f"KK_INDEX_CLAMP_OK cases={args.cases} crossing={crossing}")


if __name__ == "__main__":
    main()
