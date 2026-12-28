#!/bin/bash
# In the guest: run.sh DIR [LAUNCHER...]. DIR holds thread_pause64.exe and thread_pause32.exe and is writable.
# Runs every mode at both widths and exits 1 unless each gives its expected verdict.
set -u
dir=$(realpath "$1"); shift
test $# -gt 0 || set -- portwyn-open-exe
failed=0
one() { # bits mode seconds
    local out="$dir/$1-$2.txt" first alive=no
    rm -f "$out"
    cp "$dir/thread_pause$1.exe" "$dir/pause$1-$2.exe"
    "${launcher[@]}" "$dir/pause$1-$2.exe" "Z:${out//\//\\}" "$2" "$3" >"$dir/$1-$2.log" 2>&1 </dev/null &
    for _ in $(seq $((($3 + 25) * 5))); do grep -qs '^DONE' "$out" && break; sleep .2; done
    first=$(head -1 "$out" 2>/dev/null | tr -d '\r')
    if test "$2" = exit; then
        for _ in $(seq 25); do pgrep -f "^[^ ]*pause$1-$2[.]exe" >/dev/null || break; sleep .2; done
        pgrep -f "^[^ ]*pause$1-$2[.]exe" >/dev/null && { alive=yes; pkill -9 -f "^[^ ]*pause$1-$2[.]exe"; }
        test "$first" = RETURNED && test $alive = no && first="OK process ended" || first="FAIL still running: $alive (${first:-no result})"
    fi
    case "$2:$first" in
        code-stuck:"FAIL worker 1 stopped after"* | lane-bad:"FAIL wrong 0 0 1 0, failed suspends 0 of"*) verdict=pass ;;
        *-stuck:* | *-bad:*) verdict=FAILED ;;
        *:OK*) verdict=pass ;;
        *) verdict=FAILED ;;
    esac
    echo "$verdict $1-bit $2: ${first:-no result}"
    test $verdict = pass
}
launcher=("$@")
for bits in 64 32; do
    for mode in code lane code-none lane-none code-stuck lane-bad spin exit; do
        seconds=12; case $mode in *-none | *-bad) seconds=3 ;; esac
        one $bits $mode $seconds || failed=1
    done
done
exit $failed
