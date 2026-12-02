# @category: awk
# @exit: 0
# @platform: any
awk '{printf "%-6s|%4d|%s\n", $1, $2, toupper($3)}' 
