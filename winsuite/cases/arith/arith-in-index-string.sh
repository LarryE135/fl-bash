# @category: arith
# @exit: 0
# @platform: any
declare -A h; h[1+1]=x; echo "${!h[@]}"
