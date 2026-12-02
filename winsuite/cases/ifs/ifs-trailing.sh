# @category: ifs
# @exit: 0
# @platform: any
IFS=:; x="a:b:"; set -- $x; echo $#; x=":a"; set -- $x; echo $#
