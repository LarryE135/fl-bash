# @category: array
# @exit: 0
# @platform: any
f(){ local -a l=("$@"); echo ${#l[@]} "${l[-1]}"; }; a=("a b" c); f "${a[@]}"
