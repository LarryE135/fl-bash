# @category: awk
# @exit: 0
# @platform: any
echo "a b" | awk '{$0="x y z"; print NF, $3}' 
