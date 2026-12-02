# @category: pathext
# @exit: 0
# @platform: windows
printf '@echo bat-ok\r\n@exit /b 3\r\n' > b.bat; ./b.bat | tr -d '\r'; ./b.bat >/dev/null; echo rc=$?
