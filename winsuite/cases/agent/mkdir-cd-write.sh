# @category: agent
# @exit: 0
# @platform: any
mkdir -p proj/src && cd proj && cat > src/main.py <<'EOF'
print("hi")
EOF
ls -R . | head -5; wc -l src/main.py
