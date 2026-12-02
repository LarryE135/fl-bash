# @category: heredoc
# @exit: 0
# @platform: any
while read -r a b; do echo "$b-$a"; done <<EOF
1 one
2 two
EOF
