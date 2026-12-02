# @category: arith
# @exit: 0
# @platform: any
((0)); echo $?; ((5)); echo $?; let x=3+4 'y = x * 2'; echo $x $y; let 0; echo $?
