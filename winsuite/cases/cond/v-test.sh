# @category: cond
# @exit: 0
# @platform: any
declare -a a=(1); x=; [[ -v x ]] && echo xv; [[ -v a ]] && echo av; [[ -v nope ]] || echo nv
