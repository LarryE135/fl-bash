# @category: agent
# @exit: 0
# @platform: any
mkdir -p a/b; pushd a >/dev/null; pushd b >/dev/null; basename "$PWD"; popd >/dev/null; basename "$PWD"; popd >/dev/null; dirs -c
