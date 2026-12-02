# @category: ifs
# @exit: 0
# @platform: any
set -- a b c; IFS=-; echo "$*"; IFS=; echo "$*"; unset IFS; echo "$*"
