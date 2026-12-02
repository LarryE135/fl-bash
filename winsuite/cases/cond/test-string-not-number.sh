# @category: cond
# @exit: 0
# @platform: any
[ abc -eq 1 ] 2>/dev/null; echo rc=$?; [[ abc -eq 0 ]] && echo arith-zero
