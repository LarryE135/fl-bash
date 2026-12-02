# @category: glob
# @exit: 0
# @platform: any
echo no*match[ab]; ls no*match 2>/dev/null || echo none
