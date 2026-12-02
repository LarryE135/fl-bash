# @category: assoc
# @exit: 0
# @platform: any
declare -A n=([x]=5 [y]=7); echo $(( n[x] * n[y] )); (( n[x] += 1 )); echo ${n[x]}
