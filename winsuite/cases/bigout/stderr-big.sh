# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 20
seq 1 50000 >&2 2>/dev/null; seq 1 30000 1>&2 | wc -l; { seq 1 20000 >&2; } 2>&1 | tail -1
