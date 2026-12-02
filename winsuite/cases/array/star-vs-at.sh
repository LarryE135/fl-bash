# @category: array
# @exit: 0
# @platform: any
a=(a b c); IFS=-; echo "${a[*]}"; echo "${a[@]}"
