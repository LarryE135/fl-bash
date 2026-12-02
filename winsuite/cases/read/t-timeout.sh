# @category: read
# @exit: 0
# @platform: any
read -t 0.2 x < <(sleep 2); echo rc=$?
