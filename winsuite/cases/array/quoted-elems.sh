# @category: array
# @exit: 0
# @platform: any
a=("a b" "c  d" ''); echo ${#a[@]}; printf '[%s]' "${a[@]}"; echo; printf '[%s]' ${a[@]}; echo
