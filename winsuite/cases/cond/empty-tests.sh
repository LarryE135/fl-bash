# @category: cond
# @exit: 0
# @platform: any
x=; [[ -z $x ]] && echo z; [[ -n $x ]] || echo not-n; [[ $x ]] || echo empty
