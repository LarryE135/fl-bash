# @category: awk
# @exit: 0
# @platform: any
awk -F, 'NR==1{for(i=1;i<=NF;i++) h[$i]=i; next} {print $h["name"], $h["price"]}' 
