#!/bin/bash
# awk 对 gawk 对照：run.sh <flash-sh> [cases]；每行一条命令，原样执行（不做 %b 转义，
# 否则 awk 程序里的 "\n" 会被提前换成真换行，gawk 报 unterminated string）。
# bash 一侧的 awk 是 gawk（需 /usr/bin/awk -> gawk）。比较 stdout+stderr+退出码，末行 FAILS n/N
B=$1; C=${2:-$(dirname "$0")/cases.txt}
awk --version 2>/dev/null | grep -q 'GNU Awk' || { echo "awk 不是 gawk，无法对照"; exit 2; }
n=0; f=0
while IFS= read -r c || [ -n "$c" ]; do
  case $c in ''|'#'*) continue;; esac
  n=$((n+1))
  a=$(cd /tmp && bash -c "$c" 2>&1; echo "rc=$?")
  b=$(cd /tmp && "$B" -c "$c" 2>&1; echo "rc=$?")
  if [ "$a" != "$b" ]; then f=$((f+1)); echo "## $c"; echo " gawk: $a"; echo " fsh : $b"; fi
done < "$C"
echo "FAILS $f/$n"
