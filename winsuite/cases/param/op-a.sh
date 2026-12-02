# @category: param
# @exit: 0
# @platform: any
declare -i n=1; declare -r r=2; arr=(1); declare -A h=([k]=v); echo ${n@a} ${r@a} ${arr@a} ${h@a}
