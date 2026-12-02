# @category: array
# @exit: 0
# @platform: any
a=(x y z); echo ${a[0]} ${a[2]} ${#a[@]} "${a[@]}"; a[5]=w; echo ${#a[@]} ${!a[@]}
