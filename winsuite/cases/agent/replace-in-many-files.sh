# @category: agent
# @exit: 0
# @platform: any
mkdir d; for i in 1 2 3; do echo "old $i" > d/f$i; done; grep -rl old d | sort | xargs sed -i 's/old/new/'; cat d/f*
