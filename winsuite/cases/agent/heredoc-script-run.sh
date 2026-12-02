# @category: agent
# @exit: 0
# @platform: any
cat > run.sh <<'EOF'
#!/bin/bash
echo "running with $# args"
EOF
chmod +x run.sh && ./run.sh a b
