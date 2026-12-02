# @category: agent
# @exit: 0
# @platform: any
set -C; echo a > f; (echo b > f) 2>/dev/null || echo blocked; echo c >| f; cat f
