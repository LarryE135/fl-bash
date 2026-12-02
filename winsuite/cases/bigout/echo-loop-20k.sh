# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 30
for i in $(seq 1 20000); do echo "line $i"; done | tail -3; echo done
