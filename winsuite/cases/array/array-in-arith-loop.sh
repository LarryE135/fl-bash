# @category: array
# @exit: 0
# @platform: any
a=(5 3 8 1); max=0; for v in "${a[@]}"; do ((v>max)) && max=$v; done; echo $max
