# @category: awk
# @exit: 0
# @platform: any
awk '{gsub(/a/, "A"); sub(/[0-9]+/, "<&>"); print}' 
