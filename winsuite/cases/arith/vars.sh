# @category: arith
# @exit: 0
# @platform: any
a=5; b=3; echo $((a+b)) $((a*b)); ((a++)); echo $a; ((c=a*2)); echo $c; echo $((a>b ? a : b))
