# @category: awk
# @exit: 0
# @platform: any
awk -F, 'NR>1 {t+=$2*$3} END{printf "%.2f\n", t}' 
