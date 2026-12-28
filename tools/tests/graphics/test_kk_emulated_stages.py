#!/usr/bin/env python3
"""Flat inputs after a geometry shader, indices past the bound range and draws past
the count of geometry and tessellation draws, pipelines linked from a library, and
both clip depth ranges, in both shader compilers. Converted indirect draws stay in one
render pass."""
import json
import re

import kk_driver

STRIP = ("kk_flat_strip.geom", "-DOUTPUT=triangle_strip", "-DLINES=0")
LINES = ("kk_flat_strip.geom", "-DOUTPUT=line_strip", "-DLINES=1")


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    name = "kk_emulated_stages"
    program = kk_driver.prepare(args, name, {
        **{stage: (f"{name}.{stage}",) for stage in ("vert", "tesc", "tese", "frag")},
        "points": (f"{name}.geom", "-DINPUT=points"),
        "triangles": (f"{name}.geom", "-DINPUT=triangles"),
        "strip": STRIP, "strip_lines": LINES,
        "clip_geom": ("kk_clip_depth.geom",), "clip_frag": ("kk_clip_depth.frag",),
        "flat": ("kk_flat_strip.frag", "-DLINES=0"),
        "flat_lines": ("kk_flat_strip.frag", "-DLINES=1")})
    failed = []
    for converter in ("1", "0"):
        for test in ("flat", "index", "count", "split", "library", "clip"):
            tag = f"{test}-{'converter' if converter == '1' else 'text'}"
            try:
                kk_driver.run(args, tag, [program, test, program.parent],
                              PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_TESS=converter,
                              PORTWYN_KK_GPL="1", PORTWYN_KK_ENCODER_STATS="2")
            except AssertionError as error:
                failed.append(str(error))
                continue
            log = (args.output.resolve() / f"{tag}.log").read_text(errors="replace")
            assert ("path=msc stages=" in log) == (converter == "1"), f"{tag}: another compiler"
            if "PORTWYN_KK_HEAP draw=dropped" in log:
                failed.append(f"{tag}: worked on draws past the count")
            if tag == "split-converter":
                counts = json.loads(re.search("PORTWYN_KK_ENCODERS:(.*)", log)[1])
                # Two frames; each copies its image after the pass.
                if counts["render_encoders"] > 2 or counts["compute_encoders"] > 2:
                    failed.append(f"{tag}: {counts['render_encoders']} render and "
                                  f"{counts['compute_encoders']} compute encoders")
    assert not failed, "\n".join(failed)
    print("KK_EMULATED_STAGES_OK")


if __name__ == "__main__":
    main()
