# @category: array
# @exit: 0
# @platform: any
a=(1); a+=(2 3); a[10]=x; a+=(y); echo "${a[@]}" "${!a[@]}"
