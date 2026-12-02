# @category: function
# @exit: 0
# @platform: any
get(){ local -n out=$1; out="value"; }; get v; echo $v
