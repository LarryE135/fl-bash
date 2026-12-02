# @category: pathext
# @exit: 0
# @platform: windows
# @refdiff: gitbash: MSYS bash 不按 PATHEXT 查找 .cmd/.bat，只认 .exe
printf '@echo x\r\n' > cv.cmd; PATH="$PWD:$PATH"; command -v cv | sed 's#.*/##' | tr A-Z a-z
