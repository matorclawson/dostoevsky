#include <libproc.h>
#include <sys/proc_info.h>
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    char *end; long value = strtol(argv[1], &end, 10);
    if (*end || value < 1 || value > 2147483647L) return 2;
    struct proc_bsdinfo info;
    int n = proc_pidinfo((int)value, PROC_PIDTBSDINFO, 0, &info, sizeof info);
    if (n != sizeof info || info.pbi_pid != (unsigned)value) { perror("proc_pidinfo"); return 1; }
    printf("%u %" PRIu64 " %" PRIu64 " %u\n", info.pbi_pid, info.pbi_start_tvsec, info.pbi_start_tvusec, info.pbi_status);
    return 0;
}
