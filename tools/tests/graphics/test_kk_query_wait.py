#!/usr/bin/env python3
"""Waiting for a query sleeps, and a slow GPU isn't reported as lost."""
import kk_driver


def main():
    args = kk_driver.arguments(__doc__).parse_args()
    program = kk_driver.prepare(args, "kk_query_wait", {"comp": ("kk_query_wait.comp",)})
    output = kk_driver.run(args, "wait", [program, program.parent / "comp.spv"], timeout=60)
    print(output + "KK_QUERY_WAIT_OK")


if __name__ == "__main__":
    main()
