# @category: pathext
# @exit: 0
# @platform: windows
# @refdiff: gitbash: MSYS bash 不按 PATHEXT 查找 .cmd/.bat，只认 .exe
printf '@exit /b 4\r\n' > hb.bat; PATH="$PWD:$PATH"; hb; echo rc=$?
