# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([a]=); [[ -v h[a] ]] && echo yes; [[ -v h[z] ]] || echo no; [[ ${h[a]+x} ]] && echo plus
