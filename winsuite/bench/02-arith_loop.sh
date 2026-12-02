# @category: 2 万次算术循环
x=0; for i in $(seq 1 20000); do x=$((x+i)); done; echo $x
