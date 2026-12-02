# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([a]=1 [b]=2); unset 'h[a]'; echo ${#h[@]} ${h[b]} "[${h[a]}]"
