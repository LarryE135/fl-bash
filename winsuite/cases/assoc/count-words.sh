# @category: assoc
# @exit: 0
# @platform: any
declare -A c; for w in a b a c b a; do ((c[$w]++)); done; for k in a b c; do echo $k ${c[$k]}; done
