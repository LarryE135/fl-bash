# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 60
i=0; while ((i<100000)); do echo $i; ((i++)); done | tail -1
