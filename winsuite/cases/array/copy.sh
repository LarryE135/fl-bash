# @category: array
# @exit: 0
# @platform: any
a=(1 "2 3"); b=("${a[@]}"); b[0]=x; echo "${a[0]}" "${b[0]}" "${b[1]}"
