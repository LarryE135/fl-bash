# @category: arith
# @exit: 0
# @platform: any
n=255; printf '%x %o\n' $n $n; echo $((16#$(printf '%x' $n)))
