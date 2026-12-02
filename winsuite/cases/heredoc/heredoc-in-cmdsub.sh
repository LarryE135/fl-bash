# @category: heredoc
# @exit: 0
# @platform: any
x=$(cat <<EOF
inside
EOF
); echo "[$x]"
