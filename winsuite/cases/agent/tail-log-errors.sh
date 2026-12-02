# @category: agent
# @exit: 0
# @platform: any
cat > app.log <<'EOF'
ok 1
ERROR a
ok 2
ERROR b
EOF
grep -c ERROR app.log; tail -n 1 app.log; grep ERROR app.log | tail -1
