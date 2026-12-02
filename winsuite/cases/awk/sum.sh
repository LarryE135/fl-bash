# @category: awk
# @exit: 0
# @platform: any
awk '{s+=$2} END{print s, s/NR}' 
