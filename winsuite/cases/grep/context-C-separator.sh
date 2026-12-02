# @category: grep
# @exit: 0
# @platform: any
seq 1 20 | grep -C1 -E '^(5|15)$' 
