#!/usr/bin/env python3
"""Copies and reads of timestamps see the last write or reset before them."""
import kk_driver


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--rounds", type=int, default=400)
    args = parser.parse_args()
    program = kk_driver.prepare(args, "kk_timestamps", {})
    for seed in 1, 2, 3:
        last = kk_driver.run(args, f"seed-{seed}", [program, args.rounds, seed]).splitlines()[-1]
        assert last.endswith("wrong=0"), last
        print(f"KK_TIMESTAMPS_OK seed={seed} {last}")


if __name__ == "__main__":
    main()
