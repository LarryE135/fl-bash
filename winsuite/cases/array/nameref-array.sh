# @category: array
# @exit: 0
# @platform: any
f(){ local -n r=$1; r+=(new); }; a=(old); f a; echo "${a[@]}"
