#!/bin/bash
# In the guest: run every check beside this file. Exits 1 if one fails.
here=$(dirname "$(realpath "$0")")
failed=0
bash "$here/sched_handoff/run.sh" "$here/sched_handoff" || failed=1
bash "$here/dyncode/run.sh" "$here/dyncode" "$@" || failed=1
bash "$here/thread_pause/run.sh" "$here/thread_pause" "$@" || failed=1
bash "$here/thread_alert/run.sh" "$here/thread_alert" "$@" || failed=1
bash "$here/fex/run.sh" "$here/fex" "$@" || failed=1
exit $failed
