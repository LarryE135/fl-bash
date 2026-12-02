# @category: printf
# @exit: 0
# @platform: any
printf -v out '%03d-%s' 7 x; echo "$out"; printf -v arr[1] '%s' y; echo ${arr[1]}
