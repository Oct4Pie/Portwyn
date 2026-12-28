#!/usr/bin/env python3
"""The order of geometry shader invocations after tessellation, finely tessellated patches,
flat colours of quads drawn by a geometry shader, zeroed shared memory, OpQuantizeToF16,
4-bit colour formats and advanced blending, in both shader compilers."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    name = "kk_converter_results"
    program = kk_driver.prepare(args, name, {
        **{stage: (f"{name}.{stage}",) for stage in ("vert", "tesc", "geom", "frag", "comp")},
        "whole": (f"{name}.tese", "-DDOMAIN=quads"),
        **{domain: (f"{name}.tese", f"-DDOMAIN={domain}", "-DCELLS", f"-DTRIANGLES={i}")
           for i, domain in enumerate(("quads", "triangles"))},
        **{f"geom{n}": (f"{name}.geom", f"-DVERTICES={n}") for n in (3, 16, 32, 128)},
        "cascade": (f"{name}.geom", "-DVERTICES=3", "-DLAYERS=4"),
        "quad": (f"{name}.geom", "-DQUADS"), "shaded": (f"{name}.frag", "-DSHADED"),
        "flat": (f"{name}.frag", "-DFLAT"), "fill": (f"{name}.comp", "-DFILL"),
        "position": (f"{name}_depth.vert",), "matrix": (f"{name}_depth.vert", "-DMATRIX")})
    failed = []
    for compiler in ("msc", "kk"):
        for test in ("order", "limits", "quads", "compute", "blend", "depth"):
            try:
                kk_driver.run(args, f"{test}-{compiler}", [program, test, program.parent],
                              PORTWYN_KK_SHADER_COMPILER=compiler, PORTWYN_KK_MSC_TESS="1")
            except AssertionError as error:
                failed.append(str(error))
    assert not failed, "\n".join(failed)
    print("KK_CONVERTER_RESULTS_OK")


if __name__ == "__main__":
    main()
