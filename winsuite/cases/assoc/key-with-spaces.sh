# @category: assoc
# @exit: 0
# @platform: any
declare -A h; k="a b"; h[$k]=v; echo "${h[a b]}" "${h["$k"]}"
