# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([a]=1); h+=([b]=2 [c]=3); echo ${#h[@]} ${h[c]}
