# @category: 5000 次字符串操作
s=; n=0; for i in $(seq 1 5000); do s="${s}a"; v=${s:0:3}; [[ $v == aaa ]] && n=$((n+1)); done; echo ${#s} $n
