# @category: read
# @exit: 0
# @platform: any
while IFS= read -r l || [ -n "$l" ]; do echo "<$l>"; done
