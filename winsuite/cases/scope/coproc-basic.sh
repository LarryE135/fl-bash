# @category: scope
# @exit: 0
# @platform: any
coproc C { read l; echo "got:$l"; }; echo hi >&"${C[1]}"; read r <&"${C[0]}"; echo "$r"; wait
