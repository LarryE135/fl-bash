# @category: function
# @exit: 0
# @platform: any
even(){ (( $1 == 0 )) && return 0; odd $(( $1 - 1 )); }; odd(){ (( $1 == 0 )) && return 1; even $(( $1 - 1 )); }; even 10 && echo even; odd 7 && echo odd
