# @category: pathext
# @exit: 0
# @platform: windows
printf '@echo v=42\r\n' > v.cmd; x=$(./v.cmd); x=${x%$'\r'}; echo "${x#v=}"
