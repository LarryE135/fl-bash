# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 30
for i in $(seq 1 30000); do printf '%05d\n' $i; done | sha256sum
