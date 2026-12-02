# @category: arith
# @exit: 0
# @platform: any
(echo $((1/0))) 2>/dev/null; echo rc=$?; ((x=0)); echo after
