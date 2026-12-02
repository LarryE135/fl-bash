# @category: agent
# @exit: 0
# @platform: any
{ echo out; echo err >&2; } > o.txt 2> e.txt; cat o.txt e.txt; { echo both; echo e2 >&2; } &> b.txt; cat b.txt; echo app >> o.txt; cat o.txt
