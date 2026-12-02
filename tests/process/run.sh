#!/bin/bash
# Process-control tests for flash-sh (timeout, signals, process-tree kill, stdin scripts, stream separation).
# usage: run.sh /path/to/flash-sh
FSH=${1:?flash-sh path}
pass=0; fail=0
ok() { echo "PASS $1"; pass=$((pass+1)); }
ko() { echo "FAIL $1: $2"; fail=$((fail+1)); }
leftover() { pgrep -af "sleep $1" | grep -v -e pgrep -e "run.sh" >&2; }

# 1. timeout -> exit 124 quickly
s=$(date +%s.%N); "$FSH" --timeout 1 -c 'sleep 31.11' 2>/dev/null; rc=$?; e=$(date +%s.%N)
el=$(echo "$e - $s" | bc); [ $rc -eq 124 ] && [ "$(echo "$el < 3" | bc)" = 1 ] && ok timeout-124 || ko timeout-124 "rc=$rc elapsed=$el"
sleep 0.3; leftover 31.11 && ko timeout-child-killed "sleep still running" || ok timeout-child-killed

# 2. timeout kills a whole tree: background job + pipeline + nested shell
"$FSH" --timeout 1 -c 'sleep 31.22 & sleep 31.22 | cat; '"$FSH"' -c "sleep 31.22"' 2>/dev/null; rc=$?
sleep 0.3; [ $rc -eq 124 ] && ! leftover 31.22 && ok timeout-tree || { ko timeout-tree "rc=$rc"; pkill -f 'sleep 31.22'; }

# 3. SIGTERM -> 143, children gone
"$FSH" -c 'sleep 31.33; echo no' & p=$!; sleep 0.5; kill -TERM $p; wait $p; rc=$?
sleep 0.3; [ $rc -eq 143 ] && ! leftover 31.33 && ok sigterm-tree || { ko sigterm-tree "rc=$rc"; pkill -f 'sleep 31.33'; }

# 4. SIGINT (Ctrl+C) -> 130, children gone
"$FSH" -c 'sleep 31.44 | cat' & p=$!; sleep 0.5; kill -INT $p; wait $p; rc=$?
sleep 0.3; [ $rc -eq 130 ] && ! leftover 31.44 && ok sigint-tree || { ko sigint-tree "rc=$rc"; pkill -f 'sleep 31.44'; }

# 5. script from stdin
out=$(printf 'echo from-stdin\nexit 3\n' | "$FSH"); rc=$?
[ "$out" = from-stdin ] && [ $rc -eq 3 ] && ok stdin-script || ko stdin-script "out=$out rc=$rc"

# 6. script file + args
t=$(mktemp); printf 'echo "$0|$1|$#"\n' > $t; out=$("$FSH" $t a b); [ "$out" = "$t|a|2" ] && ok script-file-args || ko script-file-args "$out"; rm -f $t

# 7. -c with $0 and args
out=$("$FSH" -c 'echo "$0 $1 $2"' myname x y); [ "$out" = "myname x y" ] && ok dash-c-args || ko dash-c-args "$out"

# 8. stdout / stderr separation
o=$("$FSH" -c 'echo out; echo err >&2; ls /nope-xyz' 2>/tmp/fsh-err.txt); rc=$?
[ "$o" = out ] && grep -q '^err$' /tmp/fsh-err.txt && grep -q 'nope-xyz' /tmp/fsh-err.txt && [ $rc -ne 0 ] && ok stream-separation || ko stream-separation "o=$o rc=$rc"

# 9. exit codes
"$FSH" -c 'exit 42'; [ $? -eq 42 ] && ok exit-42 || ko exit-42 ""
"$FSH" -c 'nonexistent_cmd_q' 2>/dev/null; [ $? -eq 127 ] && ok not-found-127 || ko not-found-127 ""
"$FSH" -c 'if then' 2>/dev/null; [ $? -eq 2 ] && ok syntax-2 || ko syntax-2 ""

# 10. large output through a pipe (no deadlock)
n=$("$FSH" -c 'seq 1 200000 | cat | wc -l'); [ "$n" = 200000 ] && ok big-pipe || ko big-pipe "$n"

# 11. stdin passthrough to a child
out=$(echo piped | "$FSH" -c 'cat'); [ "$out" = piped ] && ok stdin-passthrough || ko stdin-passthrough "$out"

# 15. signals before any child process exists (the helper thread starts with the first child):
#     still 130 / 143, and output written before the signal is not lost
out=$("$FSH" -c 'echo before; kill -INT $$; echo after'); rc=$?
[ $rc -eq 130 ] && [ "$out" = before ] && ok sigint-no-child || ko sigint-no-child "rc=$rc out=$out"
"$FSH" -c 'i=0; while :; do i=$((i+1)); done' & p=$!; sleep 0.3; kill -TERM $p; wait $p; rc=$?
[ $rc -eq 143 ] && ok sigterm-busy-no-child || ko sigterm-busy-no-child "rc=$rc"
# 16. first child started after a while: the lazily started helper still kills it on SIGTERM
"$FSH" -c 'i=0; while [ $i -lt 20000 ]; do i=$((i+1)); done; sleep 31.66; echo no' & p=$!; sleep 1.2; kill -TERM $p; wait $p; rc=$?
sleep 0.3; [ $rc -eq 143 ] && ! leftover 31.66 && ok sigterm-lazy-helper || { ko sigterm-lazy-helper "rc=$rc"; pkill -f 'sleep 31.66'; }

echo "process tests: $pass passed, $fail failed"
