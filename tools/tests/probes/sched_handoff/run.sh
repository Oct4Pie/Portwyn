#!/bin/bash
# In the guest: run.sh DIR. DIR holds sched_handoff. Needs 2 CPUs and an idle desktop.
# Half of the wakes must take under 100 us. The fault this finds takes about 4,500 us (twopin).
set -u
failed=0
for mode in pair busy burst pinned two twobusy twopin; do
    lines=1; case $mode in two*) lines=2 ;; esac
    text=$(timeout 60 "$1/sched_handoff" $mode) || text="stopped with $?"
    if awk -v want=$lines '{ for (i = 1; i < NF; i++) if ($i == "p50") { n++; if ($(i + 1) >= 100) bad = 1 } }
                           END { exit bad || n != want }' <<<"$text"; then verdict=pass; else verdict=FAILED; failed=1; fi
    echo "$verdict $mode: ${text//$'\n'/; }"
done
exit $failed
