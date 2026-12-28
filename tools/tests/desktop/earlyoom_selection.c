/* Runs the real patched earlyoom selector on a fake proc tree. No signals.
 * Prints the PID and name it would end, or nothing. Every cmdline is a FIFO
 * without a writer: accessing it would hang this test, just as a FEX mmap
 * lock can hang the real read.
 */
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "globals.h"
#include "kill.h"

int main(int argc, char** argv)
{
    assert(argc == 4);
    procdir_path = argv[1];
    regex_t ignore, prefer;
    assert(regcomp(&ignore, argv[2], REG_EXTENDED | REG_NOSUB) == 0);
    assert(regcomp(&prefer, argv[3], REG_EXTENDED | REG_NOSUB) == 0);
    poll_loop_args_t args = {
        .ignore_root_user = true,
        .sort_by_rss = true,
        .ignore_regex = &ignore,
        .prefer_regex = &prefer,
    };
    assert(setenv("PORTWYN_EARLYOOM_NO_CMDLINE", "1", 1) == 0);
    assert(setenv("PORTWYN_EARLYOOM_SAFE_DESKTOP", "1", 1) == 0);
    procinfo_t victim = find_largest_process(&args);
    if (victim.pid > 0) {
        assert(victim.cmdline[0] == 0);
        printf("%d %s\n", victim.pid, victim.name);
    }
    regfree(&ignore);
    regfree(&prefer);
    return 0;
}
