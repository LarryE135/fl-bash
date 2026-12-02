# @category: heredoc
# @exit: 0
# @platform: any
for i in 1 2; do cat <<EOF
iter $i
EOF
done
