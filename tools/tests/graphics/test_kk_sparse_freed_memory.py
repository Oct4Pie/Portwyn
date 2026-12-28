#!/usr/bin/env python3
"""Tiles that still map freed memory don't write into other memory."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_sparse_freed_memory", {})
    output = kk_driver.run(args, "tiles", [program, 20])
    assert output == "rounds=20 wrong=0 changed=0\n", output
    print("KK_SPARSE_FREED_MEMORY_OK")


if __name__ == "__main__":
    main()
