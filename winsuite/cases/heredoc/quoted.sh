# @category: heredoc
# @exit: 0
# @platform: any
x=V
cat <<'EOF'
no $x $(expansion) \n
EOF
