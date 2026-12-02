# @category: jobs
# @exit: 0
# @platform: any
# @timeout: 15
(exit 7) & a=$!; (exit 8) & b=$!; wait $b; echo $?; wait $a; echo $?
