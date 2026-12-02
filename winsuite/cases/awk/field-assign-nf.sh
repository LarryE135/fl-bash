# @category: awk
# @exit: 0
# @platform: any
echo "a b c d" | awk '{NF=2; print; $5="e"; print; print NF}' 
