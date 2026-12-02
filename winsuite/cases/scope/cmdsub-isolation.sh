# @category: scope
# @exit: 0
# @platform: any
x=1; y=$(x=5; echo $x); echo $x $y
