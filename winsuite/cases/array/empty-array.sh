# @category: array
# @exit: 0
# @platform: any
a=(); echo ${#a[@]} "[${a[@]}]"; set -u; echo "${a[@]+${a[@]}}ok"
