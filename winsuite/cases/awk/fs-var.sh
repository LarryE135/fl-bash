# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{FS=","; OFS="|"} {$1=$1; print}' 
