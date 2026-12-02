# @category: grep
# @exit: 0
# @platform: any
grep -q ERROR && echo found; grep -q NOPE; echo rc=$?
