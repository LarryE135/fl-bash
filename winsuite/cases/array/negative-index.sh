# @category: array
# @exit: 0
# @platform: any
a=(1 2 3); echo ${a[-1]} ${a[-2]}; a[-1]=z; echo "${a[@]}"
