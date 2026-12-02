# @category: agent
# @exit: 0
# @platform: any
n=$(printf 'a\nb\nc\n' | wc -l); if [ "$n" -gt 2 ]; then echo "many ($n)"; fi
