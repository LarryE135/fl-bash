# @category: ifs
# @exit: 0
# @platform: any
unset IFS; x="a	b
c"; set -- $x; echo $#
