# @category: pathext
# @exit: 0
# @platform: windows
# @refdiff: gitbash: MSYS bash 不按 PATHEXT 查找 .cmd/.bat，只认 .exe
printf '@echo found %%1\r\n' > hellocmd.cmd; PATH="$PWD:$PATH"; hellocmd x | tr -d '\r' 
