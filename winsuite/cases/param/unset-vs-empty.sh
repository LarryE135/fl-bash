# @category: param
# @exit: 0
# @platform: any
x=; [[ -v x ]] && echo set; unset x; [[ -v x ]] || echo unset; a=(1); [[ -v a[0] ]] && echo elem
