# @category: array
# @exit: 0
# @platform: any
a=([3]=c [1]=a); a[7]=g; echo "${a[@]}" "${!a[@]}" ${#a[@]}
