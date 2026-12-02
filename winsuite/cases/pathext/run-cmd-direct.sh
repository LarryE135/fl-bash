# @category: pathext
# @exit: 0
# @platform: windows
printf '@echo cmd-ok %%1\r\n' > t.cmd; ./t.cmd arg | tr -d '\r' 
