# @category: eval-source
# @exit: 0
# @platform: any
eval 'arr=(x "y z")'; echo ${#arr[@]} "${arr[1]}"
