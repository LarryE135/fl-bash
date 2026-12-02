# @category: array
# @exit: 0
# @platform: any
printf '%s\n' a b c d e | { mapfile -t -s 1 -n 3 arr; echo "${arr[@]}"; }
