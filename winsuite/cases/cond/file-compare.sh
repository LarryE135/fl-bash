# @category: cond
# @exit: 0
# @platform: any
touch -d 2020-01-01 old; touch new; [[ new -nt old ]] && echo newer; [[ old -ot new ]] && echo older; [[ f -ef f ]] 2>/dev/null; touch f; [[ f -ef ./f ]] && echo same
