#!/bin/bash
# In the guest: run.sh DIR [LAUNCHER...]. DIR holds thread_alert64.exe and thread_alert32.exe and is writable.
# Exits 1 unless every check passes.
set -u
dir=$(realpath "$1"); shift
test $# -gt 0 || set -- portwyn-open-exe
failed=0
for run in 32:self:20 32:pool:60 64:pool:60; do
    IFS=: read -r bits mode seconds <<<"$run"
    out="$dir/$bits-$mode.txt"
    rm -f "$out"
    "$@" "$dir/thread_alert$bits.exe" "Z:${out//\//\\}" $mode $seconds >"$dir/$bits-$mode.log" 2>&1 </dev/null &
    for _ in $(seq $(((seconds + 60) * 5))); do grep -qs '^DONE' "$out" && break; sleep .2; done
    first=$(head -1 "$out" 2>/dev/null | tr -d '\r')
    case "$first" in OK*) verdict=pass ;; *) verdict=FAILED; failed=1 ;; esac
    grep -qs '^DONE' "$out" || pkill -9 -f "thread_alert$bits[.]exe"
    echo "$verdict $bits-bit $mode: ${first:-no result}"
done
exit $failed
