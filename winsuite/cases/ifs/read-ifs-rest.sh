# @category: ifs
# @exit: 0
# @platform: any
echo "a:b:c:d" | { IFS=: read -r x y; echo "$x|$y"; }
