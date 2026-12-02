# @category: ifs
# @exit: 0
# @platform: any
echo "a:b:c" | { IFS=: read -r x y z; echo "$y|$z|$x"; }
