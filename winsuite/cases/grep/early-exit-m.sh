# @category: grep
# @exit: 0
# @platform: any
seq 1 1000000 | grep -m1 99; echo rc=$?
