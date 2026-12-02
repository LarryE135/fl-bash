# @category: agent
# @exit: 0
# @platform: any
out=$(ls nonexistent 2>&1); rc=$?; echo "rc=$rc"; [ $rc -ne 0 ] && echo failed
