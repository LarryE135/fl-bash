# @category: printf
# @exit: 0
# @platform: any
for r in "a 1" "bbb 22" "cc 333"; do set -- $r; printf '%-4s|%4d\n' "$1" "$2"; done
