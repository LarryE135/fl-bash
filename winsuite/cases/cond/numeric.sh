# @category: cond
# @exit: 0
# @platform: any
[[ 10 -gt 9 ]] && echo gt; [[ 3 -le 3 ]] && echo le; [[ 010 -eq 8 ]] && echo octal || echo dec; [[ 1+1 -eq 2 ]] && echo arith
