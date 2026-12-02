# @category: crlf
# @exit: 0
# @platform: windows
printf '@echo l1\r\n@echo l2\r\n' > two.bat; ./two.bat | while read -r l; do echo "[${l%$'\r'}]"; done
