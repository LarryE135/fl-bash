# @category: awk
# @exit: 0
# @platform: any
echo "a::b::c" | awk -F'::' '{print $2, NF}' 
