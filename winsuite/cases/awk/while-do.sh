# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{i=0; while (i<3) {printf "%d ", i; i++}; do {j++} while (j<5); print "j=" j}' 
