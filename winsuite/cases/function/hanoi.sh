# @category: function
# @exit: 0
# @platform: any
n=0; h(){ (( $1 == 0 )) && return; h $(( $1-1 )) $2 $4 $3; n=$((n+1)); h $(( $1-1 )) $4 $3 $2; }; h 8 a b c; echo $n
