# @category: assoc
# @exit: 0
# @platform: any
declare -A a=([k1]=v1 [k2]=v2) b; for k in "${!a[@]}"; do b[$k]=${a[$k]}; done; echo ${b[k1]} ${b[k2]} ${#b[@]}
