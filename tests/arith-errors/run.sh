#!/bin/bash
# 已知差异（不修）：$(( (1 ))缺右括号时外层解析器措辞；bash -c 下函数内报错前缀为 "environment"。
# 算术报错对照：run.sh <flash-sh> [cases]；输出不一致的条目，末行 FAILS n/N
B=$1; C=${2:-$(dirname "$0")/cases.txt}
i=0; fails=0
while IFS= read -r c; do c=$(printf "%b" "$c")
  [ -z "$c" ] && continue
  i=$((i+1))
  a=$(cd /tmp && bash -c "$c" 2>&1; echo "rc=$?")
  b=$(cd /tmp && "$B" -c "$c" 2>&1; echo "rc=$?")
  b2=$(printf '%s\n' "$b" | sed 's/^flash-sh:/bash:/')
  if [ "$a" != "$b2" ]; then fails=$((fails+1)); echo "### $i: $c"; echo "--bash:"; echo "$a"; echo "--fsh:"; echo "$b"; fi
  # script-file mode
  printf '%s\n' "$c" > /tmp/arcase.sh
  a=$(cd /tmp && bash /tmp/arcase.sh 2>&1; echo "rc=$?")
  b=$(cd /tmp && "$B" /tmp/arcase.sh 2>&1; echo "rc=$?")
  b2=$(printf '%s\n' "$b" | sed 's/^flash-sh:/bash:/')
  if [ "$a" != "$b2" ]; then fails=$((fails+1)); echo "### $i(file): $c"; echo "--bash:"; echo "$a"; echo "--fsh:"; echo "$b"; fi
done < "$C"
echo "FAILS $fails/$((i*2))"
