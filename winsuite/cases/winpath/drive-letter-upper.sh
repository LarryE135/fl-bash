# @category: winpath
# @exit: 0
# @platform: windows
cd /C/Windows 2>/dev/null && pwd | tr A-Z a-z || echo no-upper
