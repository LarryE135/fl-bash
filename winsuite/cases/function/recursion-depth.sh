# @category: function
# @exit: 0
# @platform: any
d(){ (( $1 == 0 )) && { echo bottom; return; }; d $(( $1 - 1 )); }; d 200
