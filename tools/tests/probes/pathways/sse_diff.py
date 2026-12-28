#!/usr/bin/env python3
"""Compare two sse_bits files: sse_diff.py REFERENCE OTHER."""
import struct
import sys
from collections import Counter

RECORD = struct.Struct("<12sHBB16s")
DOUBLE = {"sqrtsd", "cvtss2sd", "cvtps2pd"}


def lanes(op, raw):
    wide = op in DOUBLE or op.endswith(("sd", "pd")) and not op.startswith("cmp")
    return [(int.from_bytes(raw[i:i + (8 if wide else 4)], "little"), 64 if wide else 32)
            for i in range(0, 16, 8 if wide else 4)]


def kind(value, bits):
    exponent, fraction = (0x7f800000, 0x7fffff) if bits == 32 else (0x7ff << 52, (1 << 52) - 1)
    if value & exponent == exponent and value & fraction:
        return "nan"
    if not value & exponent:
        return "tiny" if value & fraction else "zero"
    return "number"


def main():
    left, right = (open(p, "rb").read() for p in sys.argv[1:3])
    if len(left) != len(right):
        sys.exit("different record counts")
    if not left or len(left) % RECORD.size:
        sys.exit("empty or cut off")
    seen, total = Counter(), 0
    for a, b in zip(RECORD.iter_unpack(left), RECORD.iter_unpack(right)):
        total += 1
        if a == b:
            continue
        op = a[0].rstrip(b"\0").decode()
        mode = "+".join(n for n, bit in (("FTZ", 0x8000), ("DAZ", 0x40)) if a[1] & bit) or "plain"
        for (x, bits), (y, _) in zip(lanes(op, a[4]), lanes(op, b[4])):
            if x != y:
                pair = kind(x, bits), kind(y, bits)
                if pair == ("nan", "nan"):
                    pair = ("nan sign",) if (x ^ y) == 1 << (bits - 1) else ("nan payload",)
                seen[mode, " -> ".join(pair), op] += 1
    print(f"{total} records, {sum(seen.values())} lanes differ")
    groups = Counter()
    for (mode, what, _), n in seen.items():
        groups[mode, what] += n
    for (mode, what), n in groups.most_common():
        ops = [f"{o} {c}" for (m, w, o), c in seen.most_common() if (m, w) == (mode, what)]
        print(f"  {mode:8} {what:18} {n:6}  {', '.join(ops[:9])}")
    return bool(seen)


if __name__ == "__main__":
    sys.exit(main())
