# @category: param
# @exit: 0
# @platform: any
x=v; echo "${x:+alt}" "[${y:+alt}]"; y=; echo "[${y+set}]" "[${y:+nonnull}]"
