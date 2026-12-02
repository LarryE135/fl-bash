# @category: grep
# @exit: 0
# @platform: any
echo a > c1; printf 'a\na\n' > c2; grep -c a c1 c2
