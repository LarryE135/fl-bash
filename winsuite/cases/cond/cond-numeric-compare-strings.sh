# @category: cond
# @exit: 0
# @platform: any
[[ 10 < 9 ]] && echo lexical; (( 10 < 9 )) || echo numeric
