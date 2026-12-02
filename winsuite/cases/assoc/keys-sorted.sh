# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([c]=3 [a]=1 [b]=2); for k in "${!h[@]}"; do echo "$k=${h[$k]}"; done | sort
