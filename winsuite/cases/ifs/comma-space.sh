# @category: ifs
# @exit: 0
# @platform: any
IFS=", "; x="a, b,,c ,d"; set -- $x; echo $#; printf '[%s]' "$@"; echo
