# @category: cond
# @exit: 0
# @platform: any
for s in 2024-01-15 2024-1-5 abc; do [[ $s =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] && echo "$s ok" || echo "$s bad"; done
