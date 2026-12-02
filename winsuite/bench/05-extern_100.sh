# @category: 100 次外部命令（hostname）
for i in $(seq 1 100); do hostname >/dev/null; done
