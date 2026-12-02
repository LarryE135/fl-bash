# @category: array
# @exit: 0
# @platform: any
a=(1 2 3 4); unset 'a[1]'; echo "${a[@]}" "${!a[@]}"; a=("${a[@]}"); echo "${!a[@]}"
