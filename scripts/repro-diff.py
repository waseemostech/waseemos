#!/usr/bin/env python3
"""Diagnose nondeterminism between two independently built release binaries.

Prints the number and first offsets of differing bytes with printable context,
plus printable strings unique to each binary, so CI reproducibility failures can
be root-caused without uploading large artifacts.
"""
import re
import sys
from pathlib import Path


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: repro-diff.py <binary_a> <binary_b>", file=sys.stderr)
        return 2
    a = Path(sys.argv[1]).read_bytes()
    b = Path(sys.argv[2]).read_bytes()
    diffs = [i for i, (x, y) in enumerate(zip(a, b)) if x != y]
    print(f"differing_bytes={len(diffs)} size_a={len(a)} size_b={len(b)}")
    for offset in diffs[:12]:
        lo = max(0, offset - 48)
        hi = min(len(a), offset + 48)
        ctx_a = "".join(chr(c) if 32 <= c < 127 else "." for c in a[lo:hi])
        ctx_b = "".join(chr(c) if 32 <= c < 127 else "." for c in b[lo:hi])
        print(f"offset={offset} a={a[offset]:02x} b={b[offset]:02x}")
        print(f"  A: {ctx_a}")
        print(f"  B: {ctx_b}")
    strings = lambda buf: set(re.findall(rb"[\x20-\x7e]{8,}", buf))
    only_a = sorted(s.decode("ascii", "replace") for s in (strings(a) - strings(b)))[:20]
    only_b = sorted(s.decode("ascii", "replace") for s in (strings(b) - strings(a)))[:20]
    print("strings_only_in_a:", only_a)
    print("strings_only_in_b:", only_b)
    return 0


if __name__ == "__main__":
    sys.exit(main())
