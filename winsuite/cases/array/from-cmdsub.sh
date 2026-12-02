# @category: array
# @exit: 0
# @platform: any
a=($(printf '%s\n' one two three)); echo ${#a[@]} ${a[1]}
