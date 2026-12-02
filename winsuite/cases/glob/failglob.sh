# @category: glob
# @exit: 0
# @platform: any
shopt -s failglob; (echo *.none) 2>/dev/null; echo rc=$?
