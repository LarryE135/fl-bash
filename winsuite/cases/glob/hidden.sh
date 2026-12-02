# @category: glob
# @exit: 0
# @platform: any
touch .h a; echo *; echo .*[!.]*; shopt -s dotglob; echo *
