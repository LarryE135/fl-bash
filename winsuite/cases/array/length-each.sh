# @category: array
# @exit: 0
# @platform: any
a=(a bb ccc); for x in "${a[@]}"; do echo -n "${#x} "; done; echo
