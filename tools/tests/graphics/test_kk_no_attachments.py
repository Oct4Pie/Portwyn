#!/usr/bin/env python3
"""Passes without attachments lose no pixel to the size the driver gives the target."""
import kk_driver

STAGES = ("vert", "frag", "geom", "tesc")


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--passes", type=int, default=400)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    shaders = {stage: (f"kk_no_attachments.{stage}",) for stage in STAGES}
    shaders["plain"] = ("kk_no_attachments.vert", "-DPLAIN")
    shaders["tese"] = ("kk_occlusion_split.tese",)
    program = kk_driver.prepare(args, "kk_no_attachments", shaders)
    for tag, settings in {
            "metal-text": {"PORTWYN_KK_SHADER_COMPILER": "kk"},
            "converter": {"PORTWYN_KK_SHADER_COMPILER": "msc", "PORTWYN_KK_MSC_TESS": "1",
                          "PORTWYN_KK_VERTEX_RELEASE": "1"}}.items():
        last = kk_driver.run(args, tag, [program, program.parent, args.passes, args.seed],
                             timeout=1200, **settings).splitlines()[-1]
        assert last.endswith("wrong=0"), (tag, last)
        print(f"KK_NO_ATTACHMENTS_OK {tag} {last}")


if __name__ == "__main__":
    main()
