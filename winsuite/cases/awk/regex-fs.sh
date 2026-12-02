# @category: awk
# @exit: 0
# @platform: any
echo "a1b22c333d" | awk -F'[0-9]+' '{print $1 $2 $3 $4, NF}' 
