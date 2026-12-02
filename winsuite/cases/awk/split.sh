# @category: awk
# @exit: 0
# @platform: any
awk 'BEGIN{n=split("a:b:c", arr, ":"); print n, arr[1], arr[3]}' 
