# @category: quoting
# @exit: 0
# @platform: any
f(){ echo $#; }; f "" ''; f "" a ""; x=; f $x "$x"
