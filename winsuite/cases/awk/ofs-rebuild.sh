# @category: awk
# @exit: 0
# @platform: any
awk -v OFS=- '{$2=$2*2; print}' 
