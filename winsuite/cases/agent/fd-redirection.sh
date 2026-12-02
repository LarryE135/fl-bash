# @category: agent
# @exit: 0
# @platform: any
exec 3> out3; echo via3 >&3; exec 3>&-; cat out3; exec 4<out3; read l <&4; echo "[$l]"
