# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{for (i=1;i<=5;i++) s = s (i%2 ? "o" : "e"); print s}' 
