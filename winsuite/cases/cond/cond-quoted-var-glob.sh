# @category: cond
# @exit: 0
# @platform: any
p="*"; [[ abc == $p ]] && echo glob; [[ abc == "$p" ]] || echo literal
