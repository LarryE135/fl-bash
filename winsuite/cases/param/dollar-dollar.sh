# @category: param
# @exit: 0
# @platform: any
a=$$; b=$(echo $$); [ "$a" = "$b" ] && echo same-pid; (c=$BASHPID; [ "$c" != "$a" ] && echo sub-diff)
