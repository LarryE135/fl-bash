# @category: array
# @exit: 0
# @platform: any
a=(x y z); (IFS=,; echo "${a[*]}"); printf -v s '%s;' "${a[@]}"; echo "${s%;}"
