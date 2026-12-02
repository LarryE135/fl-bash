# @category: array
# @exit: 0
# @platform: any
readarray -d , -t arr <<< "x,y,z"; printf '[%s]' "${arr[@]}"; echo
