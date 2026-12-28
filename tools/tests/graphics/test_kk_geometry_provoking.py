#!/usr/bin/env python3
"""Flat outputs, the layer, the viewport and the primitive ID of a geometry shader come
from the first or the last vertex of each primitive, and all of these shaders use the
converter. Its images equal those of the Metal text, and so do the counters of a
statistics query."""
from collections import Counter

import kk_driver

SIZE, LAYERS = 64, 4
PLANE = SIZE * SIZE * 4
INPUTS = ("points", "lines", "triangles", "lines_adjacency", "triangles_adjacency")
OUTPUTS = {"points": 1, "line_strip": 2, "triangle_strip": 3}
KINDS = {"plain": (), "runs": ("-DRUNS=3",), "layer": ("-DLAYER",), "viewport": ("-DVIEWPORT",),
         "primitive": ("-DPRIMITIVE",), "position": ("-DPOSITION_ONLY",), "root": ("-DROOT",),
         "cascade": ("-DRUNS=3", "-DCASCADE")}


def differing(a, b, tolerance=2):
    """Pixels whose colours are further apart than the tolerance."""
    if a == b:
        return 0
    return sum(any(abs(x - y) > tolerance for x, y in zip(a[i:i + 4], b[i:i + 4]))
               for i in range(0, len(a), 4) if a[i:i + 4] != b[i:i + 4])


def wrong_layers(image, plain):
    """The layer is the low bits of the flat number, which is in green."""
    wrong = sum(1 for i in range(0, len(image), 4) if image[i + 3] and image[i + 1] & 3 != i // PLANE)
    layers = [image[n * PLANE:(n + 1) * PLANE] for n in range(LAYERS)]
    return wrong + sum(any(layer[i + 3] for layer in layers) != bool(plain[i + 3])
                       for i in range(0, PLANE, 4))


def wrong_viewports(image, layered):
    """Viewport n is moved by 7n, 5n. It shows what layer n has, except for blue."""
    wrong = 0
    for i in range(0, PLANE, 4):
        if image[i + 3]:
            n = image[i + 1] & 3
            x, y = i // 4 % SIZE - 7 * n, i // 4 // SIZE - 5 * n
            at = n * PLANE + (y * SIZE + x) * 4
            wrong += (x < 0 or y < 0 or image[i:i + 2] != layered[at:at + 2] or
                      image[i + 3] != layered[at + 3])
    return wrong


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    name = "kk_geometry_provoking"
    program = kk_driver.prepare(args, name, {
        "vert": (f"{name}.vert",), "frag_flat": (f"{name}.frag",),
        "frag_layer": (f"{name}.frag", "-DREAD_LAYER"),
        "frag_primitive": (f"{name}.frag", "-DPRIMITIVE"),
        "frag_position": (f"{name}.frag", "-DPOSITION_ONLY"),
        **{f"{i}-{o}-{kind}": (f"{name}.geom", f"-DINPUT={i}", f"-DOUTPUT={o}", f"-DSTRIP={n}", *flags)
           for i in INPUTS for o, n in OUTPUTS.items() for kind, flags in KINDS.items()}})
    images, counted = {}, {}
    for tag, converter in (("converter", "1"), ("text", "0")):
        file = args.output.resolve() / f"{tag}.raw"
        cases = kk_driver.run(args, tag, [program, "draw", program.parent, file],
                              PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_TESS=converter,
                              PORTWYN_KK_MSC_ADDRESS_LOG="1").split()
        data = file.read_bytes()
        file.unlink()
        counts = kk_driver.run(args, f"{tag}-count", [program, "count", program.parent, file],
                               PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_TESS=converter)
        counted[tag] = [line.split() for line in counts.splitlines()], file.read_bytes()
        file.unlink()
        assert len(data) == len(cases) * PLANE * LAYERS
        images[tag] = {case: data[i * PLANE * LAYERS:(i + 1) * PLANE * LAYERS]
                       for i, case in enumerate(cases)}
    log = (args.output.resolve() / "converter.log").read_text(errors="replace")
    failed = [] if "path=msl" not in log else ["a pipeline used Metal text"]
    if "MSC_ADDRESS stage=geometry lookups=0 shared=0 root=2" not in log:
        failed.append("the pushed address was not a root address")
    (counters, image), (expected, text) = counted["converter"], counted["text"]
    # Three triangles, with one and with three invocations each.
    if counters != expected or [c[:2] for c in counters] != [["9", "3"], ["9", "9"]]:
        failed.append(f"statistics {counters} instead of {expected}")
    if differing(image, text):
        failed.append("wrong image with a statistics query")
    drawn = Counter()
    for case, image in images["converter"].items():
        shape, kind = case.rsplit("-", 2)[0], case.split("-")[2]
        other = {k: images["converter"][f"{shape}-{k}-{case.rsplit('-', 1)[1]}"]
                 for k in ("plain", "layer")}
        drawn[kind] += sum(map(bool, image[3::4]))
        wrong = (wrong_layers(image, other["plain"]) if kind == "layer" else
                 wrong_viewports(image, other["layer"]) if kind == "viewport" else 0)
        if kind == "root":
            wrong += image != other["plain"]
        # An edge through a pixel centre can round the other way once it is moved.
        if kind == "viewport" and wrong * 50 < sum(map(bool, image[3::4])):
            wrong = 0
        wrong += differing(image, images["text"][case])
        if wrong:
            failed.append(f"{case}: {wrong} wrong pixels")
    assert not failed, "\n".join(failed)
    assert all(drawn[kind] > 10000 for kind in KINDS), drawn
    print(f"KK_GEOMETRY_PROVOKING_OK cases={len(images['converter'])}")


if __name__ == "__main__":
    main()
