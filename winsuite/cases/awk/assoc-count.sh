# @category: awk
# @exit: 0
# @platform: any
awk '{c[$2]++} END{for (k in c) print k, c[k]}' | sort
