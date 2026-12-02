# @category: cond
# @exit: 0
# @platform: any
[[ a.c =~ "a.c" ]] && echo lit; [[ abc =~ "a.c" ]] || echo nolit; [[ abc =~ a.c ]] && echo re
