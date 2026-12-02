# @category: param
# @exit: 0
# @platform: any
s=abcdefgh; echo ${s:2} ${s:2:3} ${s: -3} ${s: -3:2} ${s:1:-2} ${s:(-2)}
