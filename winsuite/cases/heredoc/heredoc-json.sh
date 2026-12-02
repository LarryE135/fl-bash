# @category: heredoc
# @exit: 0
# @platform: any
name=demo; n=3
cat <<EOF
{"name": "$name", "count": $n, "list": [$(seq -s, 1 $n)]}
EOF
