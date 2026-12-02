# @category: arith
# @exit: 0
# @platform: any
m=08; echo $((10#$m + 1)); (echo $((m+1))) 2>/dev/null || echo octal-error
