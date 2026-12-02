# @category: arith
# @exit: 0
# @platform: any
a=(1 2 3); ((a[1]+=10)); echo ${a[@]} $((a[0]+a[1]))
