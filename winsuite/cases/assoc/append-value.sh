# @category: assoc
# @exit: 0
# @platform: any
declare -A h=([k]=x); h[k]+=y; h[n]+=z; echo ${h[k]} ${h[n]}
