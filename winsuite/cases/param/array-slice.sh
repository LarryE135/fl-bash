# @category: param
# @exit: 0
# @platform: any
a=(a b c d e); echo ${a[@]:1:2} ${a[@]: -2} ${a[@]:3}
