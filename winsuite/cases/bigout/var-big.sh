# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 30
s=$(seq 1 50000); echo ${#s}; set -- $s; echo $#
