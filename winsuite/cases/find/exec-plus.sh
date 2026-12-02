# @category: find
# @exit: 0
# @platform: any
mkdir -p t/a/b t/c; touch t/1.txt t/a/2.txt t/a/b/3.md t/c/4.txt t/.hid; find t -name '*.txt' -exec echo {} + | tr ' ' '\n' | sort
