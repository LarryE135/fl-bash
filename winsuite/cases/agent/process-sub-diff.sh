# @category: agent
# @exit: 0
# @platform: any
diff <(printf 'a\nb\n') <(printf 'a\nc\n'); echo rc=$?
