# @category: agent
# @exit: 0
# @platform: any
if ! grep -q needle haystack.txt 2>/dev/null; then echo "needle not found (rc=$?)"; fi
