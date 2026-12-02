# @category: array
# @exit: 0
# @platform: any
a=(10 20 30); i=1; echo ${a[i+1]} ${a[$i]} $(( a[0] + a[2] ))
