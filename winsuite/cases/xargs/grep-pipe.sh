# @category: xargs
# @exit: 0
# @platform: any
mkdir g; echo hit > g/1; echo miss > g/2; echo hit > g/3; ls g | sed 's#^#g/#' | xargs grep -l hit
