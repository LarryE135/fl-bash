# @category: cond
# @exit: 0
# @platform: any
x=file.txt; [[ $x == *.txt ]] && echo txt; [[ $x == *.@(txt|md) ]] && echo ext; [[ $x == f[a-z]le* ]] && echo cls
