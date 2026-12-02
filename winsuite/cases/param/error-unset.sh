# @category: param
# @exit: 0
# @platform: any
unset zz; (echo ${zz:?must be set}) 2>/dev/null; echo rc=$?; echo after
