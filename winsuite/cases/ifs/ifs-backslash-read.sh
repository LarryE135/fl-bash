# @category: ifs
# @exit: 0
# @platform: any
printf 'a\\:b:c\n' | { IFS=: read x y; echo "$x|$y"; }
