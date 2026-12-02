# @category: coreutils
# @exit: 0
# @platform: any
echo teed | tee t1 t2 >/dev/null; cat t1 t2; echo more | tee -a t1 >/dev/null; cat t1
