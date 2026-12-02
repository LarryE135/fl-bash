# @category: assoc
# @exit: 0
# @platform: any
declare -A h; h[10]=a; h[9]=b; h[01]=c; echo ${h[10]} ${h[9]} ${h[01]} "[${h[1]}]"
