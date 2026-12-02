# @category: param
# @exit: 0
# @platform: any
s=abcdefgh; a=(1 22 333); echo ${#s} ${#a[@]} ${#a[2]} ${#}; set -- x y; echo ${#}
