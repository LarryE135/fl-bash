# @category: grep
# @exit: 0
# @platform: any
seq 1 1000000 | grep -q 5; echo rc=$?
