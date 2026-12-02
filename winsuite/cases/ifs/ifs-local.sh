# @category: ifs
# @exit: 0
# @platform: any
f(){ local IFS=:; x="1:2"; set -- $x; echo $#; }; f; x="1:2"; set -- $x; echo $#
