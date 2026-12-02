# @category: bigout
# @exit: 0
# @platform: any
# @timeout: 30
seq 1 200000 | grep 7 | sed 's/7/x/' | awk '{n++} END{print n}' 
