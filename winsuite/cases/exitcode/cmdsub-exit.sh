# @category: exitcode
# @exit: 0
# @platform: any
x=$(exit 4); echo $?; y=$(true)$(exit 2); echo $?
