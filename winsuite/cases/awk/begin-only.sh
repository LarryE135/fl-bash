# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{print 1+2, 7/2, 2^10, 10%3; x="a" "b"; print x, length(x)}' 
