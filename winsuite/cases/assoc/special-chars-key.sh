# @category: assoc
# @exit: 0
# @platform: any
declare -A h; h['$x']=1; h['a]b']=2 2>/dev/null; h[*]=3; echo ${h['$x']} ${h[*]}
