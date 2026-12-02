# @category: ifs
# @exit: 0
# @platform: any
IFS=, read -ra arr <<< "x,y z,w"; echo ${#arr[@]} "${arr[1]}"
