# @category: param
# @exit: 0
# @platform: any
set -- a b c d; echo ${@:2} ${@:2:2} ${*: -1} ${@:1:1}
