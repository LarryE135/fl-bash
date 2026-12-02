# @category: grep
# @exit: 0
# @platform: any
mkdir -p src/sub; echo 'TODO one' > src/a.txt; echo 'none' > src/b.txt; echo 'TODO two' > src/sub/c.txt; grep -rn TODO src | sort
