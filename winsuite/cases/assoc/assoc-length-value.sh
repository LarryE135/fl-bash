# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([k]=hello); echo ${#h[k]} ${h[k]:1:3} ${h[k]^^}
