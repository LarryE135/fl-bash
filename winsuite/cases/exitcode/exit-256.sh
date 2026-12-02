# @category: exitcode
# @exit: 0
# @platform: any
(exit 256); echo $?; (exit 257); echo $?; (exit -1); echo $?
