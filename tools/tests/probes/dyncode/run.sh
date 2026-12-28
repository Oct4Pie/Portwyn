#!/bin/bash
# In the guest: run.sh DIR [LAUNCHER...]. DIR holds dyncode64.exe and dyncode32.exe and is writable.
# Runs every mode at both widths and exits 1 unless each passes. churn runs as four copies at once.
set -u
cd "$1" || exit 2; shift
test $# -gt 0 || set -- portwyn-open-exe
failed=0
for bits in 64 32; do
    modes="inline reuse read readonly race return views views-noflush query process churn read-offset"
    test $bits = 64 || modes="$modes dep"
    for mode in $modes; do
        name=$bits-$mode copies=1 seconds=90
        test $mode != churn || copies=4 seconds=120
        for copy in $(seq $copies); do
            : >"$name-$copy.txt"
            printf '@echo off\r\ndyncode%s.exe %s > %s.txt 2>&1\r\necho END %%errorlevel%% >> %s.txt\r\n' \
                $bits $mode $name-$copy $name-$copy >"$name-$copy.bat"
            "$@" "$PWD/$name-$copy.bat" >"$name-$copy.log" 2>&1 </dev/null &
        done
        end=$((SECONDS + seconds))
        while test $SECONDS -lt $end; do
            test "$(cat "$name"-[1-4].txt | grep -c '^END')" -lt $copies || break
            sleep .2
        done
        verdict=pass text=
        for copy in $(seq $copies); do
            one=$(tr -d '\r' <"$name-$copy.txt" | tr '\n' ';')
            case "$one" in *"PASS $mode "*"END 0"*) ;; *) verdict=FAILED; failed=1 ;; esac
            case "$one" in *END*) ;; *) one="$one no end after $seconds s;"; pkill -9 -f "dyncode$bits[.]exe" ;; esac
            text="$text$one"
        done
        rm -f "$name"-[1-4].txt "$name"-[1-4].bat
        echo "$verdict $bits-bit $mode: $text"
    done
done
exit $failed
