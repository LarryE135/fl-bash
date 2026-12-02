# @category: agent
# @exit: 0
# @platform: any
printf '%-10s %5s\n' NAME SIZE; for f in alpha beta; do printf '%-10s %5d\n' "$f" ${#f}; done
