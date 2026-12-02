# @category: cond
# @exit: 0
# @platform: any
[[ 1 -eq 1 && ( 2 -eq 3 || 4 -eq 4 ) ]] && echo ok; [[ ! -e /nonexistent ]] && echo neg
