# @category: coreutils
# @exit: 0
# @platform: any
timeout 0.3 sleep 3; echo rc=$?; timeout 2 true; echo rc=$?
