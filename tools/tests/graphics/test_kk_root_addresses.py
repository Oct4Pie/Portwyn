#!/usr/bin/env python3
"""Reads through addresses in the push constants, with and without the root addresses."""
import re

import kk_driver


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    source = "kk_root_addresses.glsl"
    shaders = {f"{stage}{layout}": (source, "-S", stage, f"-D{stage.upper()}", *sets)
               for stage in ("vert", "frag", "comp")
               for layout, sets in enumerate(((), ("-DSETS=0",), ("-DSETS=14",)))}
    program = kk_driver.prepare(args, "kk_root_addresses", shaders)
    converter = {"PORTWYN_KK_SHADER_COMPILER": "msc", "PORTWYN_KK_MSC_ADDRESS_LOG": "1"}
    reuse = {"PORTWYN_KK_ARG_SHADOW": "1", "PORTWYN_KK_MSC_BIND_SKIP": "1",
             "PORTWYN_KK_MSC_PARTIAL_BIND": "1", "PORTWYN_KK_MSC_PUSH_ONLY_REUSE": "1"}
    # The shaders compile in worker processes and join the pipelines later.
    workers = {"PORTWYN_KK_MSC_LEAN": "1", "PORTWYN_KK_MSC_WARM_WORKERS": "1",
               "PORTWYN_KK_PIPELINE_FUTURES": "1", "PORTWYN_KK_PIPELINE_PROMOTE": "1"}
    for tag, settings in {
            "converter": converter,
            "converter-reuse": {**converter, **reuse},
            "converter-workers": {**converter, **reuse, **workers},
            "converter-lookups": {**converter, "PORTWYN_KK_MSC_ROOT_ADDRESS": "0"},
            "metal-text": {"PORTWYN_KK_SHADER_COMPILER": "kk"}}.items():
        last = kk_driver.run(args, tag, [program, program.parent, args.rounds, args.seed],
                             timeout=600, PORTWYN_KK_GPL="1", **settings).splitlines()[-1]
        assert last.endswith("wrong=0"), (tag, last)
        log = (args.output / f"{tag}.log").read_text(errors="replace")
        roots = sum(map(int, re.findall(r"MSC_ADDRESS stage=.* root=(\d+)", log)))
        assert (roots > 0) == ("lookups" not in tag and tag != "metal-text"), (tag, roots)
        print(f"KK_ROOT_ADDRESSES_OK {tag} root_loads={roots} {last}")


if __name__ == "__main__":
    main()
