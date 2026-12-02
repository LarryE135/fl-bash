# @category: 1 万次函数调用
f(){ local a=$1; r=$((a*2)); }; for i in $(seq 1 10000); do f $i; done; echo $r
