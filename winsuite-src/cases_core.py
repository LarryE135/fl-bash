# -*- coding: utf-8 -*-
"""语言核心题：引号/IFS/参数展开/数组/printf/read/heredoc/trap/set -e/pipefail/子 shell/
glob/算术/[[ ]]/case/函数/eval/source/退出码。"""
from gen import C

# ---------------------------------------------------------------- quoting 引号与转义
Q = "quoting"
C(Q, "single-double", r'''echo 'single $HOME' "double $((1+2))" \$escaped "a\"b" 'it'\''s' ''')
C(Q, "ansi-c", r'''echo $'tab\there' $'nl\nx' $'\x41\101\u4e2d' $'\e' | od -c | head -3''')
C(Q, "ansi-c-quote", r'''printf '%s|' $'a\'b' $'c\\d' $'\cA' | od -An -c''')
C(Q, "backslash-in-dq", r'''echo "a\b" "a\\b" "a\$b" "a\`b" "a\"b" "a\
b"''')
C(Q, "backslash-unquoted", r'''echo a\b a\\b a\ b \a\b\c''')
C(Q, "empty-args", r'''f(){ echo $#; }; f "" ''; f "" a ""; x=; f $x "$x"''')
C(Q, "dollar-at-quoted", r'''set -- "a b" c "" d; for x in "$@"; do echo "[$x]"; done; echo "$*"; IFS=,; echo "$*"''')
C(Q, "dollar-star-unquoted", r'''set -- "a b" c; for x in $*; do echo "<$x>"; done; for x in $@; do echo "{$x}"; done''')
C(Q, "nested-quotes", r'''x="it's"; echo "$x" '"$x"' "'$x'"; echo "$(echo "inner \"q\"")"''')
C(Q, "quote-removal-cmdsub", r'''echo $(echo '"q"') "$(echo 'a  b')" $(echo 'a  b')''')
C(Q, "tilde", r'''HOME=/h; echo ~ ~/x "~" '~' a~b; x=~/y; echo $x''')
C(Q, "tilde-assign-colon", r'''HOME=/h; PATHX=~/a:~/b; echo $PATHX''')
C(Q, "brace-quoted", r'''echo {a,b} "{a,b}" '{a,b}' \{a,b\} {a,"b c"}''')
C(Q, "brace-seq", r'''echo {1..5} {a..e} {5..1} {1..10..3} {01..03} {z..x}''')
C(Q, "brace-nested", r'''echo x{a,b{1,2},c}y; echo {a,b}{1,2}''')
C(Q, "brace-no-expand", r'''echo {a} {a,} {,b} {} a{b ''')
C(Q, "word-split-literal", r'''x="a   b	c"; echo $x; echo "$x"''')
C(Q, "dq-special-chars", r'''echo "*" "?" "[a]" "~" "#notcomment" a#b''')
C(Q, "comment", r'''echo a # comment
echo b#c # tail
# full line''')
C(Q, "locale-dollar", r'''echo $"hello"''')
C(Q, "printf-q-roundtrip", r'''s=$'a b\tc\'d"e$f'; q=$(printf %q "$s"); eval "t=$q"; [ "$s" = "$t" ] && echo same''')
C(Q, "at-q-roundtrip", r'''s=$'x y\nz'"'"; eval "t=${s@Q}"; [ "$s" = "$t" ] && echo ok; echo ${s@Q}''')
C(Q, "assign-no-split", r'''x="a b"; y=$x; echo "$y"; z=*; echo "$z"''')
C(Q, "unicode-escape", r'''echo $'\u00e9\U0001F600' | od -An -tx1''')
C(Q, "cmd-subst-quotes", r'''echo "$(printf '%s\n' "a b" 'c"d')"''')

# ---------------------------------------------------------------- IFS
I = "ifs"
C(I, "default", r'''x=" a  b  c "; set -- $x; echo $#: "$1" "$3"''')
C(I, "comma", r'''IFS=,; x="a,b,,c"; set -- $x; echo $#; for i in "$@"; do echo "[$i]"; done''')
C(I, "comma-space", r'''IFS=", "; x="a, b,,c ,d"; set -- $x; echo $#; printf '[%s]' "$@"; echo''')
C(I, "empty-ifs", r'''IFS=; x="a b c"; set -- $x; echo $#''')
C(I, "unset-ifs", r'''unset IFS; x="a	b
c"; set -- $x; echo $#''')
C(I, "newline-only", r'''IFS=$'\n'; x=$'l1 a\nl2 b\n\nl3'; for i in $x; do echo "[$i]"; done''')
C(I, "read-ifs", r'''echo "a:b:c" | { IFS=: read -r x y z; echo "$y|$z|$x"; }''')
C(I, "read-ifs-rest", r'''echo "a:b:c:d" | { IFS=: read -r x y; echo "$x|$y"; }''')
C(I, "star-join", r'''set -- a b c; IFS=-; echo "$*"; IFS=; echo "$*"; unset IFS; echo "$*"''')
C(I, "ifs-local", r'''f(){ local IFS=:; x="1:2"; set -- $x; echo $#; }; f; x="1:2"; set -- $x; echo $#''')
C(I, "ifs-trailing", r'''IFS=:; x="a:b:"; set -- $x; echo $#; x=":a"; set -- $x; echo $#''')
C(I, "ifs-whitespace-mix", r'''IFS=" :"; x=" a : b :: c "; set -- $x; echo $#; printf '<%s>' "$@"; echo''')
C(I, "ifs-array", r'''IFS=, read -ra arr <<< "x,y z,w"; echo ${#arr[@]} "${arr[1]}"''')
C(I, "ifs-in-for", r'''IFS=/; for p in $(echo /usr/local/bin); do echo "[$p]"; done''')
C(I, "ifs-cmdsub-lines", r'''old=$IFS; IFS=$'\n'; lines=($(printf 'a b\nc d\n')); IFS=$old; echo ${#lines[@]} "${lines[1]}"''')
C(I, "ifs-dollar-at", r'''IFS=:; set -- "a b" c; x="$@"; echo "$x"; y=$*; echo "$y"''')
C(I, "ifs-digits", r'''IFS=0; x=10203; echo $x; set -- $x; echo $#''')
C(I, "ifs-backslash-read", r'''printf 'a\\:b:c\n' | { IFS=: read x y; echo "$x|$y"; }''')

# ---------------------------------------------------------------- param 参数展开
P = "param"
pe = [
    ("default", r'''unset x; echo "${x:-def}" "${x-dash}"; x=; echo "[${x:-d2}]" "[${x-d3}]"; echo "${x:=set}" "$x"'''),
    ("alt", r'''x=v; echo "${x:+alt}" "[${y:+alt}]"; y=; echo "[${y+set}]" "[${y:+nonnull}]"'''),
    ("length", r'''s=abcdefgh; a=(1 22 333); echo ${#s} ${#a[@]} ${#a[2]} ${#}; set -- x y; echo ${#}'''),
    ("substr", r'''s=abcdefgh; echo ${s:2} ${s:2:3} ${s: -3} ${s: -3:2} ${s:1:-2} ${s:(-2)}'''),
    ("substr-oob", r'''s=abc; echo "[${s:5}]" "[${s:1:10}]" "[${s: -5}]"'''),
    ("prefix-suffix", r'''p=/usr/local/lib/libfoo.so.1; echo ${p#*/} ${p##*/} ${p%.*} ${p%%.*}'''),
    ("prefix-glob", r'''f=file.tar.gz; echo ${f%.*} ${f%%.*} ${f#*.} ${f##*.} ${f%[.]gz}'''),
    ("replace", r'''s=hello-world-hello; echo ${s/hello/bye} ${s//hello/bye} ${s/#hello/X} ${s/%hello/Y} ${s//o}'''),
    ("replace-glob", r'''s=aXbXc; echo ${s//[A-Z]/_} ${s/X*/!} ${s//?/.}'''),
    ("replace-amp", r'''s=abc; echo "${s/b/[&]}"'''),
    ("replace-empty-pattern", r'''s=abc; echo "${s//}" "${s/#/^}" "${s/%/$}"'''),
    ("case-mod", r'''s=hello; echo ${s^} ${s^^} ${s^^[lo]}; t=WORLD; echo ${t,} ${t,,} ${t,,[WO]}; u=aBc; echo ${u~} ${u~~}'''),
    ("indirect", r'''a=b; b=target; echo ${!a}; arr=(x y); n=arr; echo ${!n}'''),
    ("indirect-prefix", r'''foo_a=1; foo_b=2; bar=3; echo ${!foo_*}; for v in "${!foo_@}"; do echo $v=${!v}; done'''),
    ("error-unset", r'''unset zz; (echo ${zz:?must be set}) 2>/dev/null; echo rc=$?; echo after'''),
    ("op-Q", r'''s="it's a \"test\""; echo ${s@Q}; t=plain; echo ${t@Q}; e=; echo ${e@Q}'''),
    ("op-Q-newline", r'''s=$'a\nb\tc'; echo ${s@Q}'''),
    ("op-E", r'''s='a\tb\x41'; echo "${s@E}"'''),
    ("op-U-L-u", r'''s="hello World"; echo ${s@U} ${s@L} ${s@u}'''),
    ("op-A", r'''x="a b"; echo ${x@A}; declare -i n=5; echo ${n@A}; arr=(1 2); echo ${arr[@]@A}'''),
    ("op-a", r'''declare -i n=1; declare -r r=2; arr=(1); declare -A h=([k]=v); echo ${n@a} ${r@a} ${arr@a} ${h@a}'''),
    ("op-P", r'''PS9='x\$y'; echo "${PS9@P}" | tr -d '\n' | od -c | head -1'''),
    ("op-K", r'''declare -A h=([k]=v); arr=(a b); echo ${h[@]@K}; echo ${arr[@]@K}'''),
    ("op-Q-array", r'''arr=("a b" c "d'e"); echo ${arr[@]@Q}'''),
    ("array-slice", r'''a=(a b c d e); echo ${a[@]:1:2} ${a[@]: -2} ${a[@]:3}'''),
    ("positional-slice", r'''set -- a b c d; echo ${@:2} ${@:2:2} ${*: -1} ${@:1:1}'''),
    ("array-replace", r'''a=(apple banana cherry); echo ${a[@]/a/A} ${a[@]//a/_} ${a[@]#?} ${a[@]%y}'''),
    ("array-case", r'''a=(ab cd); echo ${a[@]^^} ${a[@]^}'''),
    ("length-utf8", r'''export LC_ALL=C.UTF-8; s="中文abc"; echo ${#s} ${s:1:2}'''),
    ("special-vars", r'''set -- a b c; echo $# $1 ${3} "${10-none}"; f(){ echo $# "$@"; }; f x "y z"; echo $0 | grep -c . >/dev/null && echo has0'''),
    ("dollar-dollar", r'''a=$$; b=$(echo $$); [ "$a" = "$b" ] && echo same-pid; (c=$BASHPID; [ "$c" != "$a" ] && echo sub-diff)'''),
    ("dollar-question", r'''false; echo $?; true; echo $?; (exit 7); echo $?; ! true; echo $?'''),
    ("dollar-underscore", r'''echo a b c >/dev/null; echo $_; : x y; echo $_'''),
    ("assign-default-positional", r'''f(){ echo "${1:-none}" "${2-unset}"; }; f; f "" x'''),
    ("nested-default", r'''unset a b; echo ${a:-${b:-deep}}; b=mid; echo ${a:-${b:-deep}}'''),
    ("default-quoted-word", r'''unset x; echo ${x:-"a  b"} "${x:-a  b}"; set -- ${x:-"p q"}; echo $#'''),
    ("random-seed", r'''RANDOM=42; a=$RANDOM; RANDOM=42; b=$RANDOM; [ "$a" = "$b" ] && echo reproducible'''),
    ("lineno", r'''echo $LINENO
f(){ echo $LINENO; }
f'''),
    ("seconds-type", r'''[[ $SECONDS =~ ^[0-9]+$ ]] && echo ok; [[ $EPOCHSECONDS =~ ^[0-9]{10}$ ]] && echo epoch'''),
    ("funcname", r'''f(){ echo $FUNCNAME ${FUNCNAME[1]-main}; g; }; g(){ echo ${FUNCNAME[@]}; }; f'''),
    ("bash-version", r'''[[ ${BASH_VERSINFO[0]} -ge 4 ]] && echo v4plus; [[ -n $BASH_VERSION ]] && echo has'''),
    ("pipestatus", r'''true | false | (exit 3); echo ${PIPESTATUS[@]}; false | true; echo ${PIPESTATUS[0]} ${PIPESTATUS[1]}'''),
    ("pipestatus-single", r'''(exit 4); echo ${PIPESTATUS[@]}; true; echo ${#PIPESTATUS[@]}'''),
    ("string-repeat", r'''printf -v s '%*s' 5 ''; echo "[${s// /=}]"'''),
    ("trim-idiom", r'''s="   hi there  "; s="${s#"${s%%[![:space:]]*}"}"; s="${s%"${s##*[![:space:]]}"}"; echo "[$s]"'''),
    ("unset-vs-empty", r'''x=; [[ -v x ]] && echo set; unset x; [[ -v x ]] || echo unset; a=(1); [[ -v a[0] ]] && echo elem'''),
]
for n, s in pe:
    C(P, n, s)

# ---------------------------------------------------------------- arrays 数组
A = "array"
arr = [
    ("basic", r'''a=(x y z); echo ${a[0]} ${a[2]} ${#a[@]} "${a[@]}"; a[5]=w; echo ${#a[@]} ${!a[@]}'''),
    ("append", r'''a=(1); a+=(2 3); a[10]=x; a+=(y); echo "${a[@]}" "${!a[@]}"'''),
    ("negative-index", r'''a=(1 2 3); echo ${a[-1]} ${a[-2]}; a[-1]=z; echo "${a[@]}"'''),
    ("sparse", r'''a=([3]=c [1]=a); a[7]=g; echo "${a[@]}" "${!a[@]}" ${#a[@]}'''),
    ("unset-elem", r'''a=(1 2 3 4); unset 'a[1]'; echo "${a[@]}" "${!a[@]}"; a=("${a[@]}"); echo "${!a[@]}"'''),
    ("quoted-elems", r'''a=("a b" "c  d" ''); echo ${#a[@]}; printf '[%s]' "${a[@]}"; echo; printf '[%s]' ${a[@]}; echo'''),
    ("star-vs-at", r'''a=(a b c); IFS=-; echo "${a[*]}"; echo "${a[@]}"'''),
    ("from-cmdsub", r'''a=($(printf '%s\n' one two three)); echo ${#a[@]} ${a[1]}'''),
    ("mapfile", r'''mapfile -t lines < <(printf 'l1\nl2\nl3\n'); echo ${#lines[@]} "${lines[2]}"'''),
    ("mapfile-options", r'''printf '%s\n' a b c d e | { mapfile -t -s 1 -n 3 arr; echo "${arr[@]}"; }'''),
    ("readarray-delim", r'''readarray -d , -t arr <<< "x,y,z"; printf '[%s]' "${arr[@]}"; echo'''),
    ("loop-index", r'''a=(p q r); for i in "${!a[@]}"; do echo "$i=${a[i]}"; done'''),
    ("arith-index", r'''a=(10 20 30); i=1; echo ${a[i+1]} ${a[$i]} $(( a[0] + a[2] ))'''),
    ("copy", r'''a=(1 "2 3"); b=("${a[@]}"); b[0]=x; echo "${a[0]}" "${b[0]}" "${b[1]}"'''),
    ("declare-a", r'''declare -a a=(1 2); declare -p a'''),
    ("declare-p-quoted", r'''a=("x y" 'q"t'); declare -p a'''),
    ("sort-idiom", r'''a=(banana apple cherry); IFS=$'\n' sorted=($(sort <<<"${a[*]}")); unset IFS; echo "${sorted[@]}"'''),
    ("join-idiom", r'''a=(x y z); (IFS=,; echo "${a[*]}"); printf -v s '%s;' "${a[@]}"; echo "${s%;}"'''),
    ("contains-idiom", r'''a=(x "y z"); [[ " ${a[*]} " == *" y z "* ]] && echo found; in(){ local e; for e in "${@:2}"; do [[ $e == "$1" ]] && return 0; done; return 1; }; in x "${a[@]}" && echo in'''),
    ("func-args-array", r'''f(){ local -a l=("$@"); echo ${#l[@]} "${l[-1]}"; }; a=("a b" c); f "${a[@]}"'''),
    ("nameref-array", r'''f(){ local -n r=$1; r+=(new); }; a=(old); f a; echo "${a[@]}"'''),
    ("length-each", r'''a=(a bb ccc); for x in "${a[@]}"; do echo -n "${#x} "; done; echo'''),
    ("empty-array", r'''a=(); echo ${#a[@]} "[${a[@]}]"; set -u; echo "${a[@]+${a[@]}}ok"'''),
    ("array-assign-index-expr", r'''i=2; a[i*2]=x; echo "${!a[@]}"''' ),
    ("array-in-arith-loop", r'''a=(5 3 8 1); max=0; for v in "${a[@]}"; do ((v>max)) && max=$v; done; echo $max'''),
    ("array-pattern-ops", r'''a=(x.txt y.log z.txt); echo "${a[@]%.*}"; echo "${a[@]/#/pre-}"'''),
]
for n, s in arr:
    C(A, n, s)

H = "assoc"
asc = [
    ("basic", r'''declare -A h; h[a]=1; h[b]=2; echo ${h[a]} ${h[b]} ${#h[@]}'''),
    ("init", r'''declare -A h=([one]=1 [two]=2 ["three x"]=3); echo ${h[one]} "${h[three x]}" ${#h[@]}'''),
    ("keys-sorted", r'''declare -A h=([c]=3 [a]=1 [b]=2); for k in "${!h[@]}"; do echo "$k=${h[$k]}"; done | sort'''),
    ("unset-key", r'''declare -A h=([a]=1 [b]=2); unset 'h[a]'; echo ${#h[@]} ${h[b]} "[${h[a]}]"'''),
    ("exists", r'''declare -A h=([a]=); [[ -v h[a] ]] && echo yes; [[ -v h[z] ]] || echo no; [[ ${h[a]+x} ]] && echo plus'''),
    ("count-words", r'''declare -A c; for w in a b a c b a; do ((c[$w]++)); done; for k in a b c; do echo $k ${c[$k]}; done'''),
    ("append-value", r'''declare -A h=([k]=x); h[k]+=y; h[n]+=z; echo ${h[k]} ${h[n]}'''),
    ("key-with-spaces", r'''declare -A h; k="a b"; h[$k]=v; echo "${h[a b]}" "${h["$k"]}"'''),
    ("declare-p", r'''declare -A h=([only]=1); declare -p h'''),
    ("local-assoc", r'''f(){ local -A m=([x]=1); echo ${m[x]}; }; f; declare -A m 2>/dev/null; echo "[${m[x]}]"'''),
    ("nameref-assoc", r'''declare -A cfg; set_kv(){ local -n t=$1; t[$2]=$3; }; set_kv cfg host local; echo ${cfg[host]}'''),
    ("values-sorted", r'''declare -A h=([a]=z [b]=y [c]=x); printf '%s\n' "${h[@]}" | sort | tr '\n' ' '; echo'''),
    ("numeric-keys", r'''declare -A h; h[10]=a; h[9]=b; h[01]=c; echo ${h[10]} ${h[9]} ${h[01]} "[${h[1]}]"'''),
    ("special-chars-key", r'''declare -A h; h['$x']=1; h['a]b']=2 2>/dev/null; h[*]=3; echo ${h['$x']} ${h[*]}'''),
    ("copy-assoc", r'''declare -A a=([k1]=v1 [k2]=v2) b; for k in "${!a[@]}"; do b[$k]=${a[$k]}; done; echo ${b[k1]} ${b[k2]} ${#b[@]}'''),
    ("arith-on-values", r'''declare -A n=([x]=5 [y]=7); echo $(( n[x] * n[y] )); (( n[x] += 1 )); echo ${n[x]}'''),
    ("iterate-sorted-keys", r'''declare -A h=([b]=2 [a]=1 [c]=3); while read -r k; do echo "$k:${h[$k]}"; done < <(printf '%s\n' "${!h[@]}" | sort)'''),
    ("assoc-length-value", r'''declare -A h=([k]=hello); echo ${#h[k]} ${h[k]:1:3} ${h[k]^^}'''),
    ("assoc-compound-append", r'''declare -A h=([a]=1); h+=([b]=2 [c]=3); echo ${#h[@]} ${h[c]}'''),
    ("assoc-unset-all", r'''declare -A h=([a]=1 [b]=2); unset h; declare -A h; echo ${#h[@]}'''),
]
for n, s in asc:
    C(H, n, s)

# ---------------------------------------------------------------- printf
PF = "printf"
fmts = [
    ("s-basic", r'''printf '%s|%s\n' a b c'''),
    ("d-forms", r'''printf '%d %5d %-5d| %05d %+d %x %X %o %#x %#o\n' 42 42 42 42 42 255 255 8 255 8'''),
    ("neg-width", r'''printf '%*d|%-*s|\n' 6 42 4 ab'''),
    ("precision", r'''printf '%.2f %.0f %8.3f %e %g %g\n' 3.14159 2.5 1.5 12345.678 0.0001 100000'''),
    ("float-g", r'''printf '%g %g %g %G\n' 1e10 123456789 0.5 1e-10'''),
    ("str-precision", r'''printf '[%.3s] [%10.2s] [%-6s]\n' abcdef xyz ab'''),
    ("percent", r'''printf '100%%\n'; printf '%s%%\n' 50'''),
    ("escapes", r'''printf 'a\tb\nc\\d\x41\101\n' | od -c | head -2'''),
    ("b-format", r'''printf '%b|' 'a\tb' 'c\nd' '\x41' '\0101'; echo'''),
    ("b-stop", r'''printf '%b' 'abc\cdef'; echo; echo end'''),
    ("q-format", r'''printf '%q\n' 'a b' "it's" '$x' $'t\tab' '' '~/x' 'safe-1.2_3'''),
    ("reuse-format", r'''printf '%s=%s\n' a 1 b 2 c'''),
    ("missing-args", r'''printf '%s|%d|%s\n' only'''),
    ("char-arg", r'''printf '%d %d\n' "'A" '"a' '''),
    ("hex-octal-input", r'''printf '%d %d %d\n' 0x1f 017 -0x10'''),
    ("v-option", r'''printf -v out '%03d-%s' 7 x; echo "$out"; printf -v arr[1] '%s' y; echo ${arr[1]}'''),
    ("invalid-number", r'''printf '%d\n' abc 2>/dev/null; echo rc=$?'''),
    ("big-int", r'''printf '%d %d\n' 9223372036854775807 -9223372036854775808'''),
    ("u-format", r'''printf '%u %i\n' 42 -3'''),
    ("c-format", r'''printf '%c%c%c\n' hello world x'''),
    ("utf8-s", r'''export LC_ALL=C.UTF-8; printf '[%s][%5s]\n' 中文 é'''),
    ("no-newline", r'''printf abc; printf '\n'; printf -- '-%s-\n' x'''),
    ("dash-format", r'''printf -- '--%s\n' a'''),
    ("star-precision", r'''printf '%.*f|%*.*s|\n' 2 3.14159 6 2 abcdef'''),
    ("zero-pad-neg", r'''printf '%05d|%-05d|% d\n' -42 -42 7'''),
    ("time-format", r'''TZ=UTC printf '%(%Y-%m-%d)T\n' 0'''),
    ("loop-table", r'''for r in "a 1" "bbb 22" "cc 333"; do set -- $r; printf '%-4s|%4d\n' "$1" "$2"; done'''),
    ("printf-to-var-loop", r'''s=; for i in 1 2 3; do printf -v s '%s%02d,' "$s" $i; done; echo "$s"'''),
    ("float-rounding", r'''printf '%.1f %.1f %.1f %.2f\n' 0.25 0.35 2.45 1.005'''),
    ("printf-exit", r'''printf '%s\n' ok; echo $?; printf 2>/dev/null; echo $?'''),
    ("octal-escape-arg", r'''printf '%s\n' '\101'; printf '\101\n' '''),
    ("width-utf8-bytes", r'''export LC_ALL=C.UTF-8; printf '|%-6s|\n' 'ab' 'é' '''),
    ("hash-flag-float", r'''printf '%#.0f %#x %#o\n' 3 0 0'''),
    ("space-flag", r'''printf '% d|% d|%+.2f\n' 5 -5 1.5'''),
    ("many-args", r'''printf '%s,' $(seq 1 20); echo'''),
]
for n, s in fmts:
    C(PF, n, s)

# ---------------------------------------------------------------- read
R = "read"
rd = [
    ("basic", r'''read a b; echo "[$a][$b]"''', "one two three\n"),
    ("raw", r'''read -r x; echo "$x"; read y; echo "$y"''', "a\\tb\\\nc\\\\d\n"),
    ("continuation", r'''read x; echo "[$x]"''', "abc\\\ndef\n"),
    ("no-trailing-newline", r'''read x; echo "rc=$? [$x]"''', "partial"),
    ("while-loop", r'''n=0; while read -r l; do n=$((n+1)); echo "$n:$l"; done; echo total $n''', "a\nb c\n\nd\n"),
    ("while-last-no-nl", r'''while IFS= read -r l || [ -n "$l" ]; do echo "<$l>"; done''', "x\ny"),
    ("leading-space", r'''IFS= read -r a; read -r b; echo "[$a][$b]"''', "  sp1  \n  sp2  \n"),
    ("array", r'''read -ra w; echo ${#w[@]} "${w[2]}"''', "w1 w2 w3 w4\n"),
    ("delim", r'''read -d : a; read -d '' b; echo "[$a][$b]"''', "x:y\nz"),
    ("n-chars", r'''read -n 3 a; read -N 2 b; echo "[$a][$b]"''', "abcdef\n"),
    ("n-stops-at-nl", r'''read -n 5 a; echo "[$a]"''', "ab\ncdef\n"),
    ("N-includes-nl", r'''read -N 4 a; echo "[$a]" | od -c | head -1''', "ab\ncdef\n"),
    ("reply", r'''read; echo "[$REPLY]"''', "  keep spaces  \n"),
    ("eof-status", r'''read x; echo rc=$?; read y; echo rc=$?''', "only\n"),
    ("timeout-zero", r'''read -t 0 && echo data-ready || echo none''', None),
    ("t-timeout", r'''read -t 0.2 x < <(sleep 2); echo rc=$?''', None),
    ("p-prompt", r'''read -p "prompt> " x 2>/dev/null; echo "[$x]"''', "val\n"),
    ("s-silent", r'''read -s x; echo "[$x]"''', "secret\n"),
    ("here-string", r'''read a b <<< "h1 h2"; echo "$b $a"'''),
    ("pipe-subshell", r'''echo piped | read x; echo "[$x]"; shopt -s lastpipe; set +m; echo piped | read y; echo "[$y]"'''),
    ("process-sub", r'''while read -r n; do s=$((s+n)); done < <(seq 1 10); echo $s'''),
    ("fd-u", r'''exec 3< <(printf 'f1\nf2\n'); read -u 3 a; read -u 3 b; exec 3<&-; echo "$a $b"'''),
    ("read-csv", r'''while IFS=, read -r name age city; do echo "$name is $age in $city"; done''', "ann,30,Paris\nbob,25,Oslo\n"),
    ("read-backslash-ifs", r'''IFS=: read -r a b; echo "$a|$b"''', "x\\:y:z\n"),
    ("read-many-vars-few-words", r'''read a b c d; echo "[$a][$b][$c][$d]"''', "one\n"),
    ("read-from-file", r'''printf 'L1\nL2\n' > f.txt; { read a; read b; } < f.txt; echo "$b $a"'''),
    ("read-crlf-linux", r'''read -r x; printf '%s' "$x" | od -c | head -1''', "ab\r\n"),
]
for t in rd:
    C(R, t[0], t[1], stdin=t[2] if len(t) > 2 else None)

# ---------------------------------------------------------------- heredoc
HD = "heredoc"
C(HD, "basic", r'''x=V
cat <<EOF
value $x
$(echo sub) $((1+1))
EOF''')
C(HD, "quoted", r'''x=V
cat <<'EOF'
no $x $(expansion) \n
EOF''')
C(HD, "dq-delim", r'''cat <<"END"
$HOME stays
END''')
C(HD, "tab-strip", "cat <<-EOF\n\tindented\n\t\tdeeper\n\tEOF\necho after")
C(HD, "backslash", r'''cat <<EOF
a\$b a\\b a\c \`x\`
line \
joined
EOF''')
C(HD, "two-heredocs", r'''cat <<A; cat <<B
first
A
second
B''')
C(HD, "into-while", r'''while read -r a b; do echo "$b-$a"; done <<EOF
1 one
2 two
EOF''')
C(HD, "to-file", r'''cat > f.txt <<'EOF'
line1
line2
EOF
wc -l < f.txt; cat f.txt''')
C(HD, "in-function", r'''f(){ cat <<EOF
arg=$1
EOF
}; f hello''')
C(HD, "pipe", r'''cat <<EOF | tr a-z A-Z
shout
EOF''')
C(HD, "empty", r'''cat <<EOF
EOF
echo done''')
C(HD, "here-string", r'''cat <<< "hs $((2*3))"; tr a-z A-Z <<< hello; wc -c <<< ""''')
C(HD, "heredoc-in-cmdsub", r'''x=$(cat <<EOF
inside
EOF
); echo "[$x]"''')
C(HD, "heredoc-fd", r'''cat 3<<EOF <&3
via fd3
EOF''')
C(HD, "heredoc-loop", r'''for i in 1 2; do cat <<EOF
iter $i
EOF
done''')
C(HD, "delim-with-suffix", r'''cat <<EOF
EOFX not end
 EOF not end
EOF''')
C(HD, "heredoc-json", r'''name=demo; n=3
cat <<EOF
{"name": "$name", "count": $n, "list": [$(seq -s, 1 $n)]}
EOF''')
C(HD, "heredoc-utf8", r'''cat <<'EOF'
中文行
emoji 😀
EOF''')

# ---------------------------------------------------------------- trap / set -e
T = "trap-errexit"
tr = [
    ("trap-exit", r'''trap 'echo bye' EXIT; echo main'''),
    ("trap-exit-code", r'''trap 'echo "exiting $?"' EXIT; (exit 3); exit 5'''),
    ("trap-exit-subshell", r'''( trap 'echo sub-exit' EXIT; echo in-sub ); echo after'''),
    ("trap-err", r'''trap 'echo "err at $LINENO rc=$?"' ERR; false; echo cont'''),
    ("trap-reset", r'''trap 'echo t' EXIT; trap - EXIT; echo done'''),
    ("trap-print", r'''trap 'echo x' EXIT INT; trap -p EXIT; trap - EXIT INT'''),
    ("trap-return", r'''f(){ trap 'echo ret-trap' RETURN; echo in-f; }; f; trap - RETURN; echo out'''),
    ("trap-debug-count", r'''n=0; trap 'n=$((n+1))' DEBUG; a=1; b=2; trap - DEBUG; echo $((n>=2))'''),
    ("kill-self-term", r'''trap 'echo got-term; exit 9' TERM; kill -TERM $$; sleep 1; echo not-here'''),
    ("trap-int-ignore", r'''trap '' INT; kill -INT $$; echo survived'''),
    ("set-e-basic", r'''set -e; echo a; false; echo not'''),
    ("set-e-if", r'''set -e; if false; then :; fi; false || echo handled; ! false; echo still'''),
    ("set-e-and-list", r'''set -e; false && echo no; echo reached; true && false; echo not'''),
    ("set-e-func", r'''set -e; f(){ false; echo in-f-after; }; f || echo f-failed; echo end'''),
    ("set-e-subshell", r'''set -e; (false; echo no); echo not-reached'''),
    ("set-e-cmdsub", r'''set -e; x=$(false); echo not-reached'''),
    ("set-e-local", r'''set -e; f(){ local x=$(false); echo local-masks; }; f'''),
    ("set-e-pipeline", r'''set -e; false | true; echo pipe-ok'''),
    ("set-e-while-cond", r'''set -e; while false; do :; done; until true; do :; done; echo ok'''),
    ("set-e-arith", r'''set -e; i=0; ((i++)) || true; echo $i; ((i++)); echo $i; ((i=0)); echo never'''),
    ("set-e-trap-err", r'''set -eE; trap 'echo trapped' ERR; f(){ false; }; f; echo never'''),
    ("set-u", r'''set -u; x=1; echo $x; (echo $nope) 2>/dev/null; echo rc=$?'''),
    ("set-u-default-ok", r'''set -u; echo "${nope:-d}" "${nope-e}"; echo ${#nope[@]} 2>/dev/null || echo fail'''),
    ("set-o-list", r'''set -euo pipefail; [[ $- == *e* ]] && echo e; [[ $- == *u* ]] && echo u; set -o | grep -E '^pipefail' | tr -s ' \t' ' ' '''),
    ("set-x", r'''set -x; a=1; echo $a; set +x; echo quiet''', ),
    ("errexit-exit-code", r'''set -e; f(){ return 7; }; f; echo no'''),
    ("set-e-negation", r'''set -e; ! true; echo still-here; true'''),
]
for n, s in tr:
    C(T, n, s)

# ---------------------------------------------------------------- pipefail
PI = "pipefail"
pp = [
    ("off", r'''false | true; echo $?'''),
    ("on", r'''set -o pipefail; false | true; echo $?; true | (exit 3) | true; echo $?'''),
    ("rightmost-fail", r'''set -o pipefail; (exit 2) | (exit 3) | true; echo $?'''),
    ("all-ok", r'''set -o pipefail; echo x | cat | wc -l; echo $?'''),
    ("with-e", r'''set -eo pipefail; echo a | grep -q b; echo not'''),
    ("with-e-handled", r'''set -eo pipefail; if ! echo a | grep -q b; then echo nomatch; fi; echo end'''),
    ("negate", r'''set -o pipefail; ! false | true; echo $?'''),
    ("pipestatus-with", r'''set -o pipefail; true | false | true; echo $? ${PIPESTATUS[*]}'''),
    ("head-sigpipe", r'''set -o pipefail; seq 1 100000 | head -1; echo rc=$?'''),
    ("yes-head", r'''yes | head -3; echo ${PIPESTATUS[1]}'''),
    ("toggle", r'''set -o pipefail; set +o pipefail; false | true; echo $?'''),
    ("subshell-inherit", r'''set -o pipefail; ( false | true; echo in-sub $? )'''),
    ("time-keyword", r'''set -o pipefail; time (false | true) 2>/dev/null; echo $?'''),
]
for n, s in pp:
    C(PI, n, s)

# ---------------------------------------------------------------- subshell & scope
S = "scope"
sc = [
    ("subshell-isolation", r'''x=1; (x=2; echo in $x); echo out $x'''),
    ("brace-group", r'''x=1; { x=2; echo in $x; }; echo out $x'''),
    ("cmdsub-isolation", r'''x=1; y=$(x=5; echo $x); echo $x $y'''),
    ("pipe-isolation", r'''x=1; echo | x=9; echo $x; echo hi | { read v; echo got $v; }; echo "[$v]"'''),
    ("local", r'''x=g; f(){ local x=l; echo $x; g; }; g(){ echo g-sees $x; }; f; echo $x'''),
    ("local-dynamic", r'''f(){ local v=outer; g; echo $v; }; g(){ v=changed; }; f; echo "[${v-unset}]"'''),
    ("export-child", r'''export EV=exported; NV=not; env | grep -E '^(EV|NV)=' '''),
    ("prefix-assign", r'''x=1; x=2 true; echo $x; f(){ echo f-sees $y; }; y=tmp f; echo "[${y-}]"'''),
    ("prefix-assign-env", r'''V=one env | grep '^V='; echo "[${V-}]"'''),
    ("declare-g", r'''f(){ declare -g G=glob; local L=loc; }; f; echo "$G [${L-}]"'''),
    ("readonly", r'''readonly R=1; (R=2) 2>/dev/null; echo rc=$? $R'''),
    ("cd-subshell", r'''mkdir -p d; (cd d; pwd | sed 's#.*/##'); pwd | sed 's#.*/##' '''),
    ("exit-in-subshell", r'''(exit 3; echo no); echo rc=$?'''),
    ("nested-subshell", r'''echo $( echo a$( echo b$( echo c ) ) ); x=$( (echo deep) ); echo $x'''),
    ("unset-function-var", r'''f(){ echo f; }; f=var; unset -f f; echo $f; type f 2>/dev/null || echo no-func'''),
    ("set-positional-in-func", r'''set -- a b; f(){ set -- x; echo $1; }; f; echo $1 $#'''),
    ("shift", r'''set -- a b c d; shift; echo $1 $#; shift 2; echo $1 $#; shift 5 || echo cannot $#'''),
    ("subshell-trap", r'''trap 'echo parent' EXIT; ( echo child ); trap - EXIT; echo end'''),
    ("bashpid-subshell", r'''echo $(( $(echo $BASHPID) != $$ ))'''),
    ("coproc-basic", r'''coproc C { read l; echo "got:$l"; }; echo hi >&"${C[1]}"; read r <&"${C[0]}"; echo "$r"; wait'''),
    ("local-array-scope", r'''a=(g); f(){ local -a a=(l1 l2); echo ${#a[@]}; }; f; echo ${a[@]}'''),
    ("typeset-i", r'''declare -i n; n="2+3"; echo $n; n+=1; echo $n; declare -l lo=ABC; declare -u up=abc; echo $lo $up'''),
]
for n, s in sc:
    C(S, n, s)

# ---------------------------------------------------------------- glob & shopt
G = "glob"
gl = [
    ("basic", r'''touch f1.txt f2.txt g.log; echo *.txt; echo f?.txt; echo [fg]*; echo *.none'''),
    ("quoted", r'''touch q1.txt; echo "*.txt" '*.txt' \*.txt'''),
    ("subdir", r'''mkdir -p d/e; touch d/x.c d/e/y.c; echo d/*.c d/*/*.c'''),
    ("hidden", r'''touch .h a; echo *; echo .*[!.]*; shopt -s dotglob; echo *'''),
    ("nullglob", r'''shopt -s nullglob; echo [*.none]; set -- *.none; echo $#'''),
    ("failglob", r'''shopt -s failglob; (echo *.none) 2>/dev/null; echo rc=$?'''),
    ("nocaseglob", r'''touch ABC.TXT; shopt -s nocaseglob; echo *.txt'''),
    ("globstar", r'''mkdir -p a/b/c; touch a/1.md a/b/2.md a/b/c/3.md; shopt -s globstar; echo **/*.md'''),
    ("globstar-dirs", r'''mkdir -p x/y; shopt -s globstar; echo x/**'''),
    ("extglob-not", r'''touch a.txt b.log c.sh; shopt -s extglob; echo !(*.txt)'''),
    ("extglob-alt", r'''touch a.jpg b.png c.gif; shopt -s extglob; echo *.@(jpg|png); echo +(a|b).*'''),
    ("extglob-case", r'''shopt -s extglob; for w in abc aaa ab1; do case $w in +(a)) echo "$w all-a";; *([a-c])) echo "$w abc";; *) echo "$w other";; esac; done'''),
    ("extglob-param", r'''shopt -s extglob; s="  trim  "; echo "[${s##+([[:space:]])}]"; f=img.JPG; echo ${f%.@(jpg|JPG)}'''),
    ("char-classes", r'''touch a1 B2 c_ 9z; echo [[:upper:]]*; echo [[:digit:]]*; echo *[[:punct:]]'''),
    ("range-negate", r'''touch a b c d; echo [!a-b]; echo [^cd]'''),
    ("glob-in-var", r'''touch v1 v2; p="v*"; echo $p "$p"'''),
    ("glob-sorted", r'''touch b10 b2 b1 B3; echo b*'''),
    ("noglob", r'''touch n1; set -f; echo n*; set +f; echo n*'''),
    ("glob-spaces", r'''touch "sp a.txt" "sp b.txt"; for f in sp*; do echo "[$f]"; done'''),
    ("glob-pattern-match", r'''[[ abc == a* ]] && echo m1; [[ abc == "a*" ]] || echo m2; p='a*'; [[ abc == $p ]] && echo m3'''),
    ("shopt-print", r'''shopt -s extglob; shopt extglob; shopt -u extglob; shopt -q extglob || echo off'''),
    ("glob-dir-slash", r'''mkdir -p dd1 dd2; touch df; echo d*/'''),
    ("glob-no-match-literal", r'''echo no*match[ab]; ls no*match 2>/dev/null || echo none'''),
    ("globignore", r'''touch a.txt b.txt c.log; GLOBIGNORE='a*'; echo *'''),
    ("glob-escape-bracket", r'''touch '[x]' x; echo \[x\]; echo [[]x[]]'''),
]
for n, s in gl:
    C(G, n, s)

# ---------------------------------------------------------------- arith 算术
AR = "arith"
exprs = [
    "1+2*3", "(1+2)*3", "10/3", "10%3", "-7/2", "-7%3", "2**10", "2**0", "1<<4", "256>>3", "0x10", "010", "2#101", "16#ff",
    "36#z", "64#_", "5&3", "5|3", "5^3", "~5", "!0", "!7", "3>2", "3<2", "3==3", "3!=3", "1&&0", "1||0", "5>3?10:20",
    "-(-3)", "+4", "9223372036854775807+1", "-9223372036854775808/-1 == -9223372036854775808 ? 1 : 0", "2**63", "3,4,5",
    "1 + 2 * 3 - 4 / 2 % 3", "(((7)))", "0x7fffffff*2", "-5>>1", "7/-2", "7%-2",
]
for i, e in enumerate(exprs):
    C(AR, f"expr-{i:02d}", f"echo $(( {e} ))")
ar2 = [
    ("vars", r'''a=5; b=3; echo $((a+b)) $((a*b)); ((a++)); echo $a; ((c=a*2)); echo $c; echo $((a>b ? a : b))'''),
    ("incdec", r'''i=5; echo $((i++)) $i $((++i)) $((i--)) $((--i)) $i'''),
    ("assign-ops", r'''i=10; ((i+=5)); ((i-=2)); ((i*=2)); ((i/=3)); ((i%=5)); ((i<<=3)); ((i|=1)); ((i^=2)); echo $i'''),
    ("cmd-status", r'''((0)); echo $?; ((5)); echo $?; let x=3+4 'y = x * 2'; echo $x $y; let 0; echo $?'''),
    ("div-zero", r'''(echo $((1/0))) 2>/dev/null; echo rc=$?; ((x=0)); echo after'''),
    ("unset-var-zero", r'''unset u; echo $((u+1)) $((u)); v=; echo $((v+2))'''),
    ("string-var-recursive", r'''a=b; b=c; c=7; echo $((a+1))'''),
    ("nested-expr-var", r'''e="2+3"; echo $((e*2)) $(($e*2))'''),
    ("arith-for", r'''for ((i=0, j=10; i<3; i++, j-=2)); do echo $i $j; done'''),
    ("arith-for-empty", r'''n=0; for ((;;)); do ((n++ >= 3)) && break; done; echo $n'''),
    ("array-elems", r'''a=(1 2 3); ((a[1]+=10)); echo ${a[@]} $((a[0]+a[1]))'''),
    ("comparisons-loop", r'''for x in 1 5 10; do if ((x>3 && x<10)); then echo $x mid; else echo $x out; fi; done'''),
    ("negative-modulo", r'''echo $(( -13 % 5 )) $(( 13 % -5 )) $(( -13 / 5 ))'''),
    ("base-out", r'''n=255; printf '%x %o\n' $n $n; echo $((16#$(printf '%x' $n)))'''),
    ("leading-zero-var", r'''m=08; echo $((10#$m + 1)); (echo $((m+1))) 2>/dev/null || echo octal-error'''),
    ("expr-cmd", r'''expr 3 + 4; expr 10 / 3; expr 7 \> 3; expr length hello; expr substr hello 2 3'''),
    ("arith-whitespace", r'''echo $((  1   +   2  )) $(( 3
+ 4 ))'''),
    ("arith-in-index-string", r'''declare -A h; h[1+1]=x; echo "${!h[@]}"'''),
    ("arith-sum-loop", r'''s=0; for i in $(seq 1 1000); do ((s+=i)); done; echo $s'''),
    ("fib", r'''a=0 b=1; for i in $(seq 1 50); do ((t=a+b, a=b, b=t)); done; echo $a'''),
    ("bc-like-float", r'''echo $(( 7 * 100 / 3 )) | sed 's/..$/.&/' '''),
]
for n, s in ar2:
    C(AR, n, s)

# ---------------------------------------------------------------- [[ ]] 与正则
CO = "cond"
cd = [
    ("string-ops", r'''[[ abc == abc ]] && echo eq; [[ abc != abd ]] && echo ne; [[ abc < abd ]] && echo lt; [[ b > a ]] && echo gt'''),
    ("empty-tests", r'''x=; [[ -z $x ]] && echo z; [[ -n $x ]] || echo not-n; [[ $x ]] || echo empty'''),
    ("numeric", r'''[[ 10 -gt 9 ]] && echo gt; [[ 3 -le 3 ]] && echo le; [[ 010 -eq 8 ]] && echo octal || echo dec; [[ 1+1 -eq 2 ]] && echo arith'''),
    ("logic", r'''[[ 1 -eq 1 && ( 2 -eq 3 || 4 -eq 4 ) ]] && echo ok; [[ ! -e /nonexistent ]] && echo neg'''),
    ("files", r'''touch f; mkdir d; ln -s f l; [[ -f f ]] && echo f; [[ -d d ]] && echo d; [[ -L l ]] && echo L; [[ -e nope ]] || echo noexist; [[ -s f ]] || echo empty; echo x>f; [[ -s f ]] && echo nonempty'''),
    ("file-compare", r'''touch -d 2020-01-01 old; touch new; [[ new -nt old ]] && echo newer; [[ old -ot new ]] && echo older; [[ f -ef f ]] 2>/dev/null; touch f; [[ f -ef ./f ]] && echo same'''),
    ("regex-basic", r'''[[ abc123 =~ [0-9]+ ]] && echo "${BASH_REMATCH[0]}"; [[ hello =~ ^h(el)(lo)$ ]] && echo "${BASH_REMATCH[1]}-${BASH_REMATCH[2]}"'''),
    ("regex-var", r'''re='^([a-z]+)@([a-z.]+)$'; [[ user@ex.com =~ $re ]] && echo "${BASH_REMATCH[2]}"'''),
    ("regex-quoted-literal", r'''[[ a.c =~ "a.c" ]] && echo lit; [[ abc =~ "a.c" ]] || echo nolit; [[ abc =~ a.c ]] && echo re'''),
    ("regex-nomatch-clears", r'''[[ x1 =~ ([0-9]) ]]; [[ yy =~ ([0-9]) ]]; echo "n=${#BASH_REMATCH[@]}"'''),
    ("regex-classes", r'''for s in 2024-01-15 2024-1-5 abc; do [[ $s =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] && echo "$s ok" || echo "$s bad"; done'''),
    ("regex-alternation", r'''for s in cat dog bird; do [[ $s =~ ^(cat|dog)$ ]] && echo "$s pet"; done'''),
    ("regex-special", r'''[[ 'a+b' =~ a\+b ]] && echo plus; [[ 'x y' =~ x\ y ]] && echo space; [[ '(p)' =~ \(p\) ]] && echo paren'''),
    ("regex-utf8", r'''export LC_ALL=C.UTF-8; [[ 中文abc =~ ^(..)abc$ ]] && echo "${BASH_REMATCH[1]}"'''),
    ("test-builtin", r'''[ a = a ] && echo eq; [ "$x" = "" ] && echo empty; test 5 -lt 7 && echo lt; [ ! -f nope ] && echo neg; [ -n "a" -a -z "" ] && echo and'''),
    ("test-string-not-number", r'''[ abc -eq 1 ] 2>/dev/null; echo rc=$?; [[ abc -eq 0 ]] && echo arith-zero'''),
    ("test-single-arg", r'''[ x ] && echo nonempty; [ "" ] || echo empty; [ -n ] && echo literal-n'''),
    ("pattern-rhs", r'''x=file.txt; [[ $x == *.txt ]] && echo txt; [[ $x == *.@(txt|md) ]] && echo ext; [[ $x == f[a-z]le* ]] && echo cls'''),
    ("v-test", r'''declare -a a=(1); x=; [[ -v x ]] && echo xv; [[ -v a ]] && echo av; [[ -v nope ]] || echo nv'''),
    ("o-test", r'''set -o pipefail; [[ -o pipefail ]] && echo on; [[ -o noclobber ]] || echo off'''),
    ("r-w-x", r'''touch f; chmod 644 f; [[ -r f ]] && echo r; [[ -w f ]] && echo w; [[ -x f ]] || echo nx; chmod +x f; [[ -x f ]] && echo x'''),
    ("cond-in-if-elif", r'''for n in 5 15 25; do if [[ $n -lt 10 ]]; then echo small; elif [[ $n -lt 20 ]]; then echo mid; else echo big; fi; done'''),
    ("cond-newlines", r'''if [[ a == a &&
  b == b ]]; then echo multiline; fi'''),
    ("cond-quoted-var-glob", r'''p="*"; [[ abc == $p ]] && echo glob; [[ abc == "$p" ]] || echo literal'''),
    ("cond-numeric-compare-strings", r'''[[ 10 < 9 ]] && echo lexical; (( 10 < 9 )) || echo numeric'''),
    ("cond-ere-backref-like", r'''s="key=value"; [[ $s =~ ^([^=]+)=(.*)$ ]] && echo "${BASH_REMATCH[1]} -> ${BASH_REMATCH[2]}"'''),
    ("cond-regex-multiple-groups", r'''[[ "v1.22.333" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] && echo "${BASH_REMATCH[@]:1}"'''),
]
for n, s in cd:
    C(CO, n, s)

# ---------------------------------------------------------------- case
CA = "case"
cs = [
    ("basic", r'''for x in apple Banana 42 ""; do case $x in a*) echo "$x: a";; [A-Z]*) echo "$x: upper";; *[0-9]*) echo "$x: num";; "") echo empty;; esac; done'''),
    ("alternatives", r'''for x in y yes n no q; do case $x in y|yes) echo Y;; n|no) echo N;; *) echo ?;; esac; done'''),
    ("fallthrough", r'''case a in a) echo one;& b) echo two;;& *) echo three;; esac'''),
    ("quoted-pattern", r'''x='*'; case abc in "$x") echo literal;; $x) echo glob;; esac; case '*' in "$x") echo lit2;; esac'''),
    ("no-match-status", r'''case z in a) echo a;; esac; echo rc=$?'''),
    ("paren-pattern", r'''case foo in (foo) echo paren;; esac'''),
    ("char-class", r'''for c in a Z 5 _ ' '; do case "$c" in [[:lower:]]) echo lower;; [[:upper:]]) echo upper;; [[:digit:]]) echo digit;; [[:space:]]) echo space;; *) echo other;; esac; done'''),
    ("option-parse", r'''set -- -v --name=x -o out file; while [ $# -gt 0 ]; do case $1 in -v) echo verbose;; --name=*) echo "name ${1#*=}";; -o) shift; echo "out $1";; -*) echo bad;; *) echo "arg $1";; esac; shift; done'''),
    ("extglob-case", r'''shopt -s extglob; for f in a.tar.gz b.zip c; do case $f in *.@(tar.gz|tgz)) echo tar;; *.zip) echo zip;; *) echo none;; esac; done'''),
    ("case-in-func-return", r'''k(){ case $1 in start) return 0;; stop) return 1;; *) return 2;; esac; }; for a in start stop x; do k $a; echo $?; done'''),
    ("case-newlines", r'''case "x" in
  x)
    echo multi
    ;;
esac'''),
    ("case-escape", r'''case 'a*b' in a\*b) echo esc;; esac; case 'a?' in 'a?') echo q;; esac'''),
    ("case-var-pattern", r'''pat='*.log'; for f in a.log b.txt; do case $f in $pat) echo "$f log";; *) echo "$f other";; esac; done'''),
]
for n, s in cs:
    C(CA, n, s)

# ---------------------------------------------------------------- functions & recursion
FN = "function"
fn = [
    ("basic", r'''greet(){ echo "hi $1"; }; greet there; function other { echo other $#; }; other a b'''),
    ("return-code", r'''f(){ return 3; }; f; echo $?; g(){ false; }; g; echo $?; h(){ true; return; }; h; echo $?'''),
    ("output-capture", r'''f(){ echo result; }; r=$(f); echo "[$r]"'''),
    ("recursion-factorial", r'''fact(){ if (( $1 <= 1 )); then echo 1; else echo $(( $1 * $(fact $(( $1 - 1 ))) )); fi; }; fact 10'''),
    ("recursion-fib-local", r'''fib(){ local n=$1; if ((n<2)); then r=$n; return; fi; fib $((n-1)); local a=$r; fib $((n-2)); r=$((a+r)); }; fib 15; echo $r'''),
    ("recursion-depth", r'''d(){ (( $1 == 0 )) && { echo bottom; return; }; d $(( $1 - 1 )); }; d 200'''),
    ("hanoi", r'''n=0; h(){ (( $1 == 0 )) && return; h $(( $1-1 )) $2 $4 $3; n=$((n+1)); h $(( $1-1 )) $4 $3 $2; }; h 8 a b c; echo $n'''),
    ("args-quoted", r'''f(){ printf '[%s]' "$@"; echo; }; f "a b" "" c; g(){ f "$@"; }; g x "y z"'''),
    ("redefine", r'''f(){ echo v1; }; f; f(){ echo v2; }; f'''),
    ("nested-def", r'''outer(){ inner(){ echo inner; }; }; outer; inner'''),
    ("func-redirect", r'''f(){ echo to-file; } > out.txt; f; cat out.txt'''),
    ("func-pipe", r'''up(){ tr a-z A-Z; }; echo abc | up'''),
    ("declare-f", r'''f(){ echo x; }; declare -F f; declare -F | grep -c 'declare -f f$' '''),
    ("type-builtin", r'''f(){ :; }; type -t f echo ls cd if 2>/dev/null | tr '\n' ' '; echo'''),
    ("command-skip-func", r'''echo(){ builtin echo wrapped "$@"; }; echo a; command echo b; unset -f echo; echo c'''),
    ("func-local-shadow", r'''x=1; f(){ local x; x=2; g; }; g(){ echo $x; }; f; echo $x'''),
    ("func-with-dash-name", r'''my-func(){ echo dashed; }; my-func; a.b(){ echo dotted; }; a.b'''),
    ("func-exit", r'''f(){ exit 4; }; (f; echo no); echo rc=$?'''),
    ("func-funcname-stack", r'''a(){ b; }; b(){ c; }; c(){ echo "${FUNCNAME[*]}"; }; a'''),
    ("func-return-string", r'''get(){ local -n out=$1; out="value"; }; get v; echo $v'''),
    ("func-default-args", r'''f(){ local a=${1:-def} b=${2:-x}; echo $a $b; }; f; f 1; f 1 2'''),
    ("mutual-recursion", r'''even(){ (( $1 == 0 )) && return 0; odd $(( $1 - 1 )); }; odd(){ (( $1 == 0 )) && return 1; even $(( $1 - 1 )); }; even 10 && echo even; odd 7 && echo odd'''),
]
for n, s in fn:
    C(FN, n, s)

# ---------------------------------------------------------------- eval / source
EV = "eval-source"
ev = [
    ("eval-basic", r'''cmd='echo hi; x=5'; eval "$cmd"; echo $x'''),
    ("eval-indirect-assign", r'''n=myvar; eval "$n=42"; echo $myvar'''),
    ("eval-quote", r'''a='b c'; eval "echo \"$a\""; eval echo "'single \$x'"'''),
    ("eval-status", r'''eval false; echo $?; eval 'exit 3' || true; echo unreachable'''),
    ("eval-loop-gen", r'''eval "for i in {1..3}; do echo n\$i; done"'''),
    ("source-file", r'''echo 'SV=sourced; sf(){ echo from-func; }' > lib.sh; source ./lib.sh; echo $SV; sf; . ./lib.sh; echo again'''),
    ("source-args", r'''echo 'echo "args: $# $1"' > a.sh; source ./a.sh x y; set -- p; . ./a.sh'''),
    ("source-return", r'''printf 'echo before\nreturn 3\necho after\n' > r.sh; . ./r.sh; echo rc=$?'''),
    ("source-missing", r'''. ./nope.sh 2>/dev/null; echo rc=$?'''),
    ("source-local-scope", r'''echo 'local L=in 2>/dev/null; G=glob' > s.sh; f(){ . ./s.sh; echo "f:$L"; }; f; echo "out:${L-unset} $G"'''),
    ("eval-array", r'''eval 'arr=(x "y z")'; echo ${#arr[@]} "${arr[1]}"'''),
    ("eval-nested", r'''x='$y'; y=final; eval eval echo $x'''),
    ("bash-c-args", r'''"$BASH" -c 'echo "$0 $1 $#"' zero one two'''),
    ("sh-script-file", r'''printf '#!/bin/bash\necho script-ran "$@"\nexit 6\n' > s.sh; chmod +x s.sh; ./s.sh a; echo rc=$?; "$BASH" s.sh b'''),
    ("declare-from-string", r'''decl="declare -A m=([a]=1 [b]=2)"; eval "$decl"; echo ${m[b]}'''),
]
for n, s in ev:
    C(EV, n, s)

# ---------------------------------------------------------------- exit codes
EX = "exitcode"
ex = [
    ("exit-n", r'''exit 42'''),
    ("exit-256", r'''(exit 256); echo $?; (exit 257); echo $?; (exit -1); echo $?'''),
    ("last-status", r'''true; false'''),
    ("not-found", r'''nosuchcommand_xyz 2>/dev/null; echo $?'''),
    ("not-executable", r'''touch ne.sh; ./ne.sh 2>/dev/null; echo $?'''),
    ("exit-in-func", r'''f(){ exit 9; }; f; echo no'''),
    ("exit-trap-preserve", r'''trap 'true' EXIT; exit 5'''),
    ("exit-trap-override", r'''trap 'exit 7' EXIT; exit 5'''),
    ("negation-exit", r'''! false'''),
    ("pipeline-exit", r'''true | false'''),
    ("if-exit", r'''if false; then :; fi; echo $?'''),
    ("while-exit", r'''while false; do :; done; echo $?; i=0; while ((i<2)); do ((i++)); (exit 3); done; echo $?'''),
    ("for-empty", r'''false; for x in; do :; done; echo $?'''),
    ("case-exit", r'''false; case a in b) ;; esac; echo $?'''),
    ("subshell-exit-propagate", r'''(false); echo $?; { false; }; echo $?'''),
    ("cmdsub-exit", r'''x=$(exit 4); echo $?; y=$(true)$(exit 2); echo $?'''),
    ("assign-only-exit", r'''x=$(false) y=1; echo $?'''),
    ("local-exit", r'''f(){ local x=$(false); echo $?; local y; y=$(false); echo $?; }; f'''),
    ("signal-exit-code", r'''"$BASH" -c 'kill -TERM $$'; echo $?; (kill -KILL $BASHPID); echo $?'''),
    ("exit-no-arg", r'''(false; exit); echo $?'''),
    ("command-not-found-127", r'''bogus_cmd_q 2>/dev/null'''),
    ("exit-big", r'''exit 300'''),
    ("set-e-exit-code", r'''set -e; (exit 6)'''),
    ("break-continue", r'''for i in 1 2 3 4; do [ $i = 2 ] && continue; [ $i = 4 ] && break; echo $i; done; for a in 1 2; do for b in 1 2; do [ $b = 2 ] && continue 2; echo $a$b; done; done'''),
    ("return-outside-func", r'''return 2>/dev/null; echo rc=$?'''),
    ("wait-exit", r'''(exit 5) & wait $!; echo $?; sleep 0.1 & wait; echo $?'''),
]
for n, s in ex:
    C(EX, n, s)

# ---------------------------------------------------------------- jobs / background（r4 后台任务）
J = "jobs"
jb = [
    ("bg-pid-real", r'''sleep 0.3 & p=$!; kill -0 $p && echo alive; wait $p; echo rc=$?'''),
    ("wait-n", r'''(sleep 0.5; exit 3) & (sleep 0.1; exit 4) & wait -n; echo first=$?; wait; echo all'''),
    ("wait-specific", r'''(exit 7) & a=$!; (exit 8) & b=$!; wait $b; echo $?; wait $a; echo $?'''),
    ("kill-bg", r'''sleep 5 & p=$!; kill $p; wait $p; echo rc=$?'''),
    ("kill-s", r'''sleep 5 & p=$!; kill -s TERM $p; wait $p; echo $?'''),
    ("kill-n", r'''sleep 5 & p=$!; kill -n 9 $p; wait $p; echo $?'''),
    ("kill-l", r'''kill -l 9; kill -l 15; kill -l TERM; kill -l 130'''),
    ("kill-percent", r'''sleep 5 & kill %1; wait; echo killed'''),
    ("jobs-list", r'''sleep 5 & jobs | sed 's/ \+/ /g'; kill %1; wait 2>/dev/null; jobs; echo end'''),
    ("jobs-p", r'''sleep 5 & p=$!; [ "$(jobs -p)" = "$p" ] && echo same; kill $p; wait 2>/dev/null; true'''),
    ("bg-output-order", r'''{ sleep 0.2; echo late; } & echo early; wait'''),
    ("parallel-collect", r'''for i in 3 1 2; do (sleep 0.$i; echo $i) & done; wait; echo done'''),
    ("bg-subshell-var", r'''x=1; { x=2; } & wait; echo $x'''),
    ("wait-unknown", r'''wait 99999 2>/dev/null; echo $?'''),
    ("disown", r'''sleep 0.2 & disown; jobs | wc -l'''),
    ("bang-after-pipeline", r'''true | sleep 0.1 & p=$!; [[ $p =~ ^[0-9]+$ ]] && echo numeric; wait'''),
    ("wait-n-loop", r'''for d in 3 1 2; do (sleep 0.$d; exit $d) & done; for i in 1 2 3; do wait -n; echo $?; done'''),
]
for n, s in jb:
    C(J, n, s, timeout=15)
