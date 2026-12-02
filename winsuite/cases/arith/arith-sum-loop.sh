# @category: arith
# @exit: 0
# @platform: any
s=0; for i in $(seq 1 1000); do ((s+=i)); done; echo $s
