# @category: param
# @exit: 0
# @platform: any
unset x; echo "${x:-def}" "${x-dash}"; x=; echo "[${x:-d2}]" "[${x-d3}]"; echo "${x:=set}" "$x"
