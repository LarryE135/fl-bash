# @category: ifs
# @exit: 0
# @platform: any
IFS=$'\n'; x=$'l1 a\nl2 b\n\nl3'; for i in $x; do echo "[$i]"; done
