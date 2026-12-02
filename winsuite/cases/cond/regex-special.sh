# @category: cond
# @exit: 0
# @platform: any
[[ 'a+b' =~ a\+b ]] && echo plus; [[ 'x y' =~ x\ y ]] && echo space; [[ '(p)' =~ \(p\) ]] && echo paren
