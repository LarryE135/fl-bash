# @category: xargs
# @exit: 0
# @platform: any
seq 1 6 | xargs -P3 -n1 echo | sort
