# @category: function
# @exit: 0
# @platform: any
a(){ b; }; b(){ c; }; c(){ echo "${FUNCNAME[*]}"; }; a
