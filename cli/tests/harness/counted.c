/* Loaded into a counted child through DYLD_INSERT_LIBRARIES; see counted.rs.
 *
 * The child first runs itself again in place with ASLR off, so every run lays
 * out memory the same way. The count starts after the second load, before the
 * program's own initializers, and ends at exit, after its destructors. Exec,
 * loading and teardown are left out: the kernel's share of them moves with
 * the machine's load. The record is "instructions involuntary-switches". */
#include <crt_externs.h>
#include <libproc.h>
#include <mach-o/dyld.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <unistd.h>

/* `_POSIX_SPAWN_DISABLE_ASLR`, from xnu's spawn_private.h. */
#define DISABLE_ASLR 0x0100

static char record[1024];
static unsigned long long start;
static long start_switches;

static unsigned long long instructions(void) {
  struct rusage_info_v4 info;
  if (proc_pid_rusage(getpid(), RUSAGE_INFO_V4, (rusage_info_t *)&info) != 0) return 0;
  return info.ri_instructions;
}

static long switches(void) {
  struct rusage usage;
  getrusage(RUSAGE_SELF, &usage);
  return usage.ru_nivcsw;
}

__attribute__((constructor)) static void counted_begin(void) {
  const char *path = getenv("BURI_COUNTED_RECORD");
  if (!path) return;
  if (!getenv("BURI_COUNTED_FIXED")) {
    setenv("BURI_COUNTED_FIXED", "1", 1);
    char self[4096];
    uint32_t size = sizeof self;
    posix_spawnattr_t attr;
    if (_NSGetExecutablePath(self, &size) == 0 && posix_spawnattr_init(&attr) == 0 &&
        posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETEXEC | DISABLE_ASLR) == 0) {
      posix_spawn(NULL, self, NULL, &attr, *_NSGetArgv(), *_NSGetEnviron());
    }
    /* Only a failed exec gets here, and it leaves no record. */
    return;
  }
  strncpy(record, path, sizeof record - 1);
  unsetenv("BURI_COUNTED_RECORD");
  unsetenv("BURI_COUNTED_FIXED");
  unsetenv("DYLD_INSERT_LIBRARIES");
  start_switches = switches();
  start = instructions();
}

__attribute__((destructor)) static void counted_end(void) {
  if (!record[0]) return;
  unsigned long long n = instructions();
  long s = switches();
  FILE *f = fopen(record, "w");
  if (!f) return;
  fprintf(f, "%llu %ld\n", n - start, s - start_switches);
  fclose(f);
}
