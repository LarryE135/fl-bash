# @category: awk
# @exit: 0
# @platform: any
awk -v re='^[bc]' '$1 ~ re {print $1}' 
