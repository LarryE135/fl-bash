# @category: assoc
# @exit: 0
# @platform: any
f(){ local -A m=([x]=1); echo ${m[x]}; }; f; declare -A m 2>/dev/null; echo "[${m[x]}]"
