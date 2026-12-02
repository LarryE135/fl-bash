# @category: heredoc
# @exit: 0
# @platform: any
f(){ cat <<EOF
arg=$1
EOF
}; f hello
