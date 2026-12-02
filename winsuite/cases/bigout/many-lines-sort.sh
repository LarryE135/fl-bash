# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 30
seq 1 50000 | sort -r | head -2; seq 1 50000 | sort -n | tail -1
