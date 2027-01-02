#!/bin/bash
# Uses programs of Alpine Linux that have windows, in Git Bash on Windows: types into them, pastes, and makes them larger.
# Also plays sound, most of it into a file, and the rest silently.
# Nobody sees any of it, as each has a desktop of its own, and what pastes also has a clipboard of its own. Windows draws
# nothing there, so the pictures are of the others.
#   cargo build --release --example stage
#   bash tests/windows.sh FOLDER [PATH OF rattle-win.exe]
# FOLDER is where `rattle-win setup alpine` was run. Pictures of the windows stay in its folder `windows`.
here=$(cd "$(dirname "$0")" && pwd); loader=$(realpath "${2:-$here/../target/release/rattle-win.exe}"); stage=$here/../target/release/examples/stage.exe
cd "$1" || exit 1
export RATTLE_TOOLCHAIN="$(pwd -W)/toolchain" MSYS_NO_PATHCONV=1
mkdir -p windows
linux() { "$loader" alpine "$@"; }
linux apk add -q foot xterm xwayland xwayland-satellite mesa-egl font-dejavu mousepad gcc musl-dev pulseaudio-dev alsa-utils alsa-plugins-pulse > windows/installed.txt 2>&1 || { cat windows/installed.txt; exit 1; }
run() { echo "run \"$(cygpath -m "$loader")\" alpine $*"; }

# What the program in the window wrote into a file has to be this.
says() {
  local said=$(linux sh -c "cat /tmp/$2 2> /dev/null; rm -f /tmp/$2")
  if [ "$said" = "$3" ]; then echo "$1: fine"; else printf '%s: wrong\n  it should say %s\n  but it says   %s\n' "$1" "$3" "$said"; fi
}
ends() { grep -q "ended with 0" "windows/$1.txt" && echo "the end of $1: fine" || echo "the end of $1: wrong"; }
# Text has soft edges, or at least two colours.
shows() {
  local colours=$(sed -n 's/^shot .* with \([0-9]*\) colours$/\1/p' "windows/$1.txt")
  if [ "${colours:-0}" -ge "$2" ]; then echo "the picture of $1: fine"; else echo "the picture of $1: wrong, as it has ${colours:-no} colours"; fi
}

# A terminal: the keyboard, pasting, copying, and another size, which the shell hears of.
foot() {
  { run foot; echo "until foot 30
wait 1000
type echo \$((6*7)) > /tmp/keys
key 0x1c
wait 500
copy echo pasted > /tmp/pasted
press 42 29 47
key 0x1c
wait 500
type printf '\\033]52;c;Y29waWVk\\007'
key 0x1c
wait 500
clipboard
type stty size > /tmp/small
key 0x1c
wait 500
size 1800 1100
wait 1000
type stty size > /tmp/large; [ \$(cut -d' ' -f2 /tmp/large) -gt \$(cut -d' ' -f2 /tmp/small) ] && echo larger > /tmp/size; exit 0
key 0x1c
ended 10"; } | "$stage" --apart > windows/foot.txt 2>&1
  says "typing into a terminal" keys 42; says "pasting" pasted pasted
  grep -q '^clipboard has "copied"' windows/foot.txt && echo "copying: fine" || echo "copying: wrong"
  says "another size" size larger; ends foot
}

# An older program, which needs an X11 server. The bridge starts that by itself.
xterm() {
  { run xterm; echo "until xterm 40
wait 2000
type echo \$((6*7)) > /tmp/older; exit 0
wait 500
shot windows/xterm.bmp
key 0x1c
ended 10"; } | "$stage" > windows/xterm.txt 2>&1
  says "typing into an X11 terminal" older 42; ends xterm; shows xterm 2
}

# An editor made with GTK: a text that no key has, and saving.
mousepad() {
  { run mousepad /tmp/text; echo "until Mousepad 40
wait 1500
type hello,
say 你好
wait 1000
press 29 31
wait 1500
shot windows/mousepad.bmp
close
ended 10"; } | "$stage" > windows/mousepad.txt 2>&1
  says "writing and saving in an editor" text "hello,你好"; ends mousepad; shows mousepad 20
}

# PulseAudio's library, which most programs use for sound.
hears() {
  local said=$(node "$(cygpath -m "$here")/heard.mjs" "$2" "${@:4}" 2>&1)
  if [ "$said" = "$3" ]; then echo "$1: fine"; else printf '%s: wrong\n  it should be\n%s\n  but it is\n%s\n' "$1" "$3" "$said"; fi
}
sound() {
  linux sh -c "cat > /tmp/sound.c; gcc -O2 -o /tmp/sound /tmp/sound.c -lpulse -lm" < "$here/sound.c" > windows/sound.txt 2>&1
  (RATTLE_WIN_SOUND=windows/sound.wav linux /tmp/sound >> windows/sound.txt 2>&1 && echo "sound into a file: fine" || echo "sound into a file: wrong") &
  (linux env SILENT=1 /tmp/sound > windows/speaker.txt 2>&1 && echo "sound for the loudspeakers: fine" || echo "sound for the loudspeakers: wrong") &
  wait
  # A second of it is cut off soon after it began. How soon depends on the clock, but without the cut it would be 3 s.
  local long=$(node "$(cygpath -m "$here")/heard.mjs" windows/sound.wav | sed 's/.*Hz, \(.*\) s/\1/')
  case $long in 2.[2-5]) echo "how long it is: fine" ;; *) echo "how long it is: wrong, as it is $long s" ;; esac
  # Half the volume is an eighth of the numbers, as PulseAudio counts like the ear.
  hears "what is heard" windows/sound.wav "2 channels, 48000 Hz, $long s
channel 0 from 0.1 to 0.4: 0.500 loud, 500 Hz
channel 1 from 0.1 to 0.4: 0.500 loud, 500 Hz
channel 0 from 1 to 1.4: 0.063 loud, 500 Hz
channel 1 from 1 to 1.4: 0.063 loud, 500 Hz" 0.1 0.4 1 1.4
  # ALSA's programs reach it through PulseAudio's library, too.
  RATTLE_WIN_SOUND=windows/alsa.wav linux aplay -q windows/sound.wav > windows/alsa.txt 2>&1
  hears "what ALSA plays" windows/alsa.wav "2 channels, 48000 Hz, $(node "$(cygpath -m "$here")/heard.mjs" windows/alsa.wav | sed 's/.*Hz, //')
channel 0 from 0.1 to 0.4: 0.500 loud, 500 Hz
channel 1 from 0.1 to 0.4: 0.500 loud, 500 Hz" 0.1 0.4
}

for one in foot xterm mousepad sound; do $one > "windows/$one.said" & done
wait
cat windows/*.said
if grep -q ": wrong" windows/*.said; then tail -n +1 windows/{foot,xterm,mousepad,sound,speaker,alsa}.txt; exit 1; fi
