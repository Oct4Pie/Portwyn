#!/usr/bin/env python3
"""Occlusion queries keep their count when the driver splits the render pass."""
import kk_driver

STAGES = ("vert", "frag", "geom", "tesc", "tese")


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    shaders = {stage: (f"kk_occlusion_split.{stage}",) for stage in STAGES}
    shaders["capture"] = ("kk_occlusion_split.vert", "-DCAPTURE")
    program = kk_driver.prepare(args, "kk_occlusion_split", shaders)
    shipped = {"PORTWYN_KK_SHADER_COMPILER": "msc", "PORTWYN_KK_MSC_TESS": "1",
               "PORTWYN_KK_VERTEX_RELEASE": "1"}
    for tag, settings in {
            "metal-text": {"PORTWYN_KK_SHADER_COMPILER": "kk"},
            "converter": shipped,
            "unroll": {**shipped, "PORTWYN_KK_INDEX_CLAMP": "0"},
            "deferred-writes": {**shipped, "PORTWYN_KK_DEFER_QUERY_WRITES": "1"}}.items():
        last = kk_driver.run(args, tag, [program, program.parent], **settings).splitlines()[-1]
        assert last.endswith("wrong=0"), (tag, last)
    print(f"KK_OCCLUSION_SPLIT_OK {last}")


if __name__ == "__main__":
    main()
