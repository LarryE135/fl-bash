# @category: crlf
# @exit: 0
# @platform: windows
# @refdiff: gitbash: MSYS 把 //c 改写成 /c 再交给 cmd，与 flash-sh 一致；若 Git Bash 设置了 MSYS_NO_PATHCONV=1 会不同
cmd //c echo hi | od -An -c | tr -s ' ' 
