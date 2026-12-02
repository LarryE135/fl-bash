# @category: exitcode
# @exit: 0
# @platform: any
"$BASH" -c 'kill -TERM $$'; echo $?; (kill -KILL $BASHPID); echo $?
