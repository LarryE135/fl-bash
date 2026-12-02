# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{x=3.14159265; print x; OFMT="%.2f"; print x; y = x ""; print y}' 
