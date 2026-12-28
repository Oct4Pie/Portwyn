#!/usr/bin/env python3
"""Geometry shaders may emit 1024 vertices without a loop."""
from pathlib import Path
import re
import subprocess
import tempfile

import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    limits = subprocess.run(["glslangValidator", "-c"], check=True, capture_output=True,
                            text=True).stdout
    with tempfile.TemporaryDirectory() as folder:
        conf = Path(folder) / "limits.conf"
        conf.write_text(re.sub(r"(?m)^(MaxGeometryOutputVertices) .*", r"\1 1024", limits))
        geometry = ("kk_geometry_points.geom", str(conf))
        program = kk_driver.prepare(args, "kk_geometry_points", {
            "vert": ("kk_geometry_points.vert",), "frag": ("kk_geometry_points.frag",),
            "points": geometry, "lines": (*geometry, "-DLINES")})
    for compiler in ("kk", "msc"):
        last = kk_driver.run(args, compiler, [program, *(
            program.parent / f"{name}.spv" for name in ("vert", "frag", "points", "lines"))],
            PORTWYN_KK_SHADER_COMPILER=compiler).splitlines()[-1]
        assert last == "shaders=2 wrong=0", f"{compiler}: {last}"
    print("KK_GEOMETRY_POINTS_OK")


if __name__ == "__main__":
    main()
