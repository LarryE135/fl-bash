# @category: agent
# @exit: 0
# @platform: any
echo "the cat the dog the end" | tr ' ' '\n' | sort | uniq -c | sort -rn | head -1 | awk '{print $2, $1}' 
