# @category: glob
# @exit: 0
# @platform: any
shopt -s nullglob; echo [*.none]; set -- *.none; echo $#
