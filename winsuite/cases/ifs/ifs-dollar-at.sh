# @category: ifs
# @exit: 0
# @platform: any
IFS=:; set -- "a b" c; x="$@"; echo "$x"; y=$*; echo "$y"
