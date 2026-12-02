# @category: quoting
# @exit: 0
# @platform: any
set -- "a b" c "" d; for x in "$@"; do echo "[$x]"; done; echo "$*"; IFS=,; echo "$*"
