# @category: awk
# @exit: 0
# @platform: any
awk -v n=2 -v s=x 'NR==n {print s $0}' 
