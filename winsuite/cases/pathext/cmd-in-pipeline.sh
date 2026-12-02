# @category: pathext
# @exit: 0
# @platform: windows
printf '@echo a\r\n@echo b\r\n' > ab.cmd; ./ab.cmd | tr -d '\r' | wc -l
