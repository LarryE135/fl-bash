# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([one]=1 [two]=2 ["three x"]=3); echo ${h[one]} "${h[three x]}" ${#h[@]}
