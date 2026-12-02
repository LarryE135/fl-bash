# @category: array
# @exit: 2
# @platform: any
a=(x "y z"); [[ " ${a[*]} " == *" y z "* ]] && echo found; in(){ local e; for e in "${@:2}"; do [[ $e == "$1" ]] && return 0; done; return 1; }; in x "${a[@]}" && echo in
