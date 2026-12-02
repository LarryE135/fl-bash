#!/usr/bin/env python3
"""Rough cargo-bloat: sum symbol sizes (nm -S) of an unstripped binary by crate name."""
import collections, re, subprocess, sys
out = subprocess.run(["nm", "-S", "--size-sort", "-C", sys.argv[1]], capture_output=True, text=True).stdout
tot = collections.Counter()
allsz = 0
for line in out.splitlines():
    parts = line.split(None, 3)
    if len(parts) < 4 or parts[2].lower() not in "tdrb":
        continue
    sz = int(parts[1], 16)
    name = parts[3]
    allsz += sz
    m = re.match(r"^(?:<)?(?:&|\*const |\*mut |dyn )?([A-Za-z_][A-Za-z0-9_]*)::", name)
    crate = m.group(1) if m else ("<C/other>" if "::" not in name else "<generic>")
    tot[crate] += sz
print(f"total symbol bytes: {allsz}")
for c, n in tot.most_common(int(sys.argv[2]) if len(sys.argv) > 2 else 40):
    print(f"{n:10d} {100*n/allsz:5.1f}%  {c}")
