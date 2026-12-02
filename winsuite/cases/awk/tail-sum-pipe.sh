# @category: awk
# @exit: 0
# @platform: any
seq 1 100 | awk '{s+=$1} END{print s}' 
