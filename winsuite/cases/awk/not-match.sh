# @category: awk
# @exit: 0
# @platform: any
awk '$3 !~ /paris/ {print $1}' 
