# @category: coreutils
# @exit: 0
# @platform: any
printf 'hello world' | base64; echo aGk= | base64 -d; echo
