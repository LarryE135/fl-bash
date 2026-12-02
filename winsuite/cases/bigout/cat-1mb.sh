# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 20
head -c 1048576 /dev/zero | tr '\0' x > big; cat big | wc -c; cat big big | wc -c
