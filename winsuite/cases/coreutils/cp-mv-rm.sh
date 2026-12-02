# @category: coreutils
# @exit: 0
# @platform: any
mkdir -p a; echo x > a/f; cp -r a b; mv b/f b/g; ls b; rm -rf a b; ls
