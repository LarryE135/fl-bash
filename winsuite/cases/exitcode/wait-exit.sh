# @category: exitcode
# @exit: 0
# @platform: any
(exit 5) & wait $!; echo $?; sleep 0.1 & wait; echo $?
