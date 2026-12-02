# @category: array
# @exit: 0
# @platform: any
a=(banana apple cherry); IFS=$'\n' sorted=($(sort <<<"${a[*]}")); unset IFS; echo "${sorted[@]}"
