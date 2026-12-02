# @category: agent
# @exit: 0
# @platform: any
printf 'name=demo\nport=80\n# comment\n' > env; while IFS='=' read -r k v; do [[ $k == \#* || -z $k ]] && continue; echo "$k -> $v"; done < env
