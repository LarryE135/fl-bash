# @category: heredoc
# @exit: 0
# @platform: any
cat > f.txt <<'EOF'
line1
line2
EOF
wc -l < f.txt; cat f.txt
