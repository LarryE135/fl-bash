# @category: function
# @exit: 0
# @platform: any
f(){ printf '[%s]' "$@"; echo; }; f "a b" "" c; g(){ f "$@"; }; g x "y z"
