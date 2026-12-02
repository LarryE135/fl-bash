# @category: awk
# @exit: 0
# @platform: any
awk 'NR==2{next} NR==4{exit} {print NR}' 
