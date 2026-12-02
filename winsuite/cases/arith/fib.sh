# @category: arith
# @exit: 0
# @platform: any
a=0 b=1; for i in $(seq 1 50); do ((t=a+b, a=b, b=t)); done; echo $a
