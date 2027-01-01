# Runs in BusyBox's shell on Linux and on Windows, in an empty folder, and has to print the same on both.
#   busybox sh busybox.sh
export LC_ALL=C TZ=UTC0 PATH=/nowhere
part() { echo "== $*"; }

part words
printf 'pear 3\napple 10\nfig 2\napple 7\n' > fruit
cat fruit; sort fruit; sort -k2 -n fruit; sort -u -k1,1 fruit; cut -d' ' -f1 fruit | sort | uniq -c
head -n 2 fruit; tail -n 1 fruit; tail -c 5 fruit; wc fruit; wc -l < fruit; tac fruit; rev fruit; nl fruit
grep -n apple fruit; grep -c e fruit; grep -v apple fruit; grep -E '^(fig|pear)' fruit; grep -q kiwi fruit || echo none
sed 's/apple/plum/; 2d' fruit; sed -n '/fig/,$p' fruit; cp fruit other; sed -i 's/ /:/g' other; cat other
awk '{s += $2; n[$1]++} END {print s, n["apple"]; printf "%5.2f|%-5s|%05d\n", 3.14159, "ab", 42}' fruit
awk -F: 'BEGIN {while (i++ < 3) print i^2; print substr("hello", 2, 3), toupper("abc"), length("four")} $2 > 2 {print $1}' other
tr a-z A-Z < fruit; tr -d '0-9\n' < fruit; echo; echo 'a  b   c' | tr -s ' '; paste -d, fruit other; fold -w 4 fruit | head -n 3
seq 1 5 | xargs; seq 1 6 | xargs -n 2 echo pair; seq 3 | tee copy | wc -l; cat copy; seq 10 -3 1 | paste -s -d+; expr 6 \* 7; expr abc : 'a\(.\)c'
printf 'one\ntwo\n' > a; printf 'two\nthree\n' > b; comm a b; diff a b; diff -u a b | tail -n +3; cmp a b; cmp a a && echo same
printf 'abc\0\377' | od -c; printf 'abc' | hexdump -C; printf 'abc' | xxd; printf 'hello' | base64; printf 'aGVsbG8=' | base64 -d; echo
echo '2^10; 7/2; scale=3; 7/2' | bc; echo '5 3 + p' | dc; printf 'a\tb\n' | expand -t 4; cal 2 2024; factor 360; strings fruit | head -n 1

part files
mkdir -p tree/one/two 'tree/with space'; echo deep > tree/one/two/file; echo x > 'tree/with space/Ünï'; touch -d @1000000000 tree/old
find tree | sort; find tree -type f -name f\*; find tree -type d | wc -l; ls tree; ls -1 tree/one; cp -r tree copied; diff -r tree copied && echo copied
mv copied/one copied/moved; ls copied; rm -r copied; [ -e copied ] || echo gone; rmdir tree 2> /dev/null || echo "not empty"
stat -c '%n %s %F %Y' tree/old tree/one/two/file | sed 's/file [0-9]*$/file/'; date -r tree/old +%F; [ fruit -nt tree/old ] && echo newer
ln fruit hard; echo more >> hard; tail -n 1 fruit; rm hard; basename /a/b.c .c; dirname /a/b.c; du -a tree | wc -l
dd if=/dev/zero of=zeros bs=1000 count=3 2> /dev/null; wc -c < zeros; dd if=fruit bs=1 skip=5 count=3 2> /dev/null; truncate -s 10 zeros; wc -c < zeros
split -l 2 fruit part-; ls part-*; cat part-* | cmp - fruit && echo joined; (cd tree/one && pwd | sed 's/.*tree/tree/' && ls ..); realpath tree/one/.. | sed 's/.*tree/tree/'
head -c 100000 /dev/urandom > random; cp random again; cmp random again && echo random; md5sum < zeros; sha1sum < zeros; sha256sum fruit; sha512sum < fruit | cut -c 1-20; cksum fruit; crc32 fruit 2> /dev/null
: > empty; [ -s empty ] || echo empty; rm part-* random again; ls | wc -l

part archives
tar cf t.tar tree fruit; tar tf t.tar | sort; mkdir out; tar xf t.tar -C out; diff -r tree out/tree && echo tar; tar czf t.tgz tree; gzip -t t.tgz && echo gzip; tar xzf t.tgz -O tree/one/two/file
gzip -c fruit | gunzip; bzip2 -c fruit | bunzip2 | cmp - fruit && echo bzip2; seq 1 20000 > long; gzip -k long; gunzip -c long.gz | cmp - long && echo long; rm long long.gz
find tree | sort | cpio -o -H newc 2> /dev/null > t.cpio; cpio -t < t.cpio 2> /dev/null

part shell
double() { echo $(($1 * 2)); }; double 21; x=abcdef; echo ${#x} ${x%ef} ${x#ab} ${x:1:2} ${none:-default} ${x/cd/--}; echo "$(echo nested $(echo deeper))"
for i in a b; do for j in 1 2; do printf '%s%s ' $i $j; done; done; echo; i=0; while [ $i -lt 3 ]; do i=$((i + 1)); [ $i = 2 ] && continue; echo turn $i; done
case fig in f*) echo f;; *) echo no;; esac; (exit 5); echo $?; true && ! false && echo logic; set -- one 'two three'; echo $# "$2"; shift; echo $1
cat << END
here $x $((1 + 1))
END
while read name count; do echo "$count of $name"; done < fruit; echo 'a b c' | { read one rest; echo $rest; }; IFS=:; for w in x:y; do echo $w; done; unset IFS
(echo out; echo err >&2) 2>&1 | sort; echo text > file; { echo to file; ls nothing; } > file 2>&1; wc -l < file; exec 3> three; echo third >&3; exec 3>&-; cat three; exec 4< fruit; read line <&4; echo $line; exec 4<&-
while getopts ab: o -a -b value; do echo $o $OPTARG; done; echo *.t[ag][rz]; echo {1,2}; eval 'echo evaluated'; type cd > /dev/null && echo type; alias; (set -e; false; echo never); echo after
trap 'echo bye' EXIT; (trap 'echo caught' USR1; sh -c "kill -USR1 \$PPID"; sleep 0.1; echo go on); trap - EXIT; sh -c 'echo $0 $1' name arg; sh -c 'kill -9 $$'; echo $?
yes | head -n 3; seq 1 100000 | head -n 1; (sleep 0.2; echo slow) & echo fast; wait; sleep 0.05 & wait $!; echo $?; sleep 10 & kill $!; wait $!; echo $?; timeout 0.1 sleep 5; echo $?
mkfifo pipe 2> /dev/null && { cat pipe & echo through > pipe; wait; }; n=0; for i in $(seq 1 30); do n=$((n + $(echo $i | sed 's/1/2/'))); done; echo $n; time true 2> /dev/null; echo done
A=1 env | grep ^A=; env -i B=2 env; export C=3; sh -c 'echo $C'; printenv C; which sed > /dev/null && echo which; nohup echo nohup 2> /dev/null; echo ls | sh | head -n 1; [ "$(pwd)" = "$PWD" ] && echo pwd; cd tree; cd - > /dev/null; ls -d tree
seq 1 200 | while read n; do echo $((n * n)); done | awk '{s += $1} END {print s}'; date -u -d '2024-02-29 12:30' +'%a %j %H:%M %s'; echo "a'b\"c" ; echo 'x y' | xargs -I{} echo '[{}]'; test 3 -gt 2; echo $?; usleep 1000; ed fruit << END
1d
1p
q
q
END
