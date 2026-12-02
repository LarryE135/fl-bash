# @category: sed
# @exit: 0
# @platform: any
printf 'x1\nx2\n' > f.txt; sed -i 's/x/y/' f.txt; cat f.txt
