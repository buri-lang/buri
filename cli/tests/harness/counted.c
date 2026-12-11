/* Loaded into a counted child through DYLD_INSERT_LIBRARIES; see counted.rs.
 *
 * The child first runs itself again in place with ASLR off, so every run lays
 * out memory the same way. The count starts after the second load, before the
 * program's own initializers, and ends at exit, after its destructors. Exec,
 * loading and teardown are left out: the kernel's share of them moves with
 * the machine's load. Before the count starts, the child waits until it runs
 * on a performance core: the kernel's share is larger on an efficiency core,
 * and a run moved between the two pays for the move. It then counts in the
 * real-time band, where no timesharing thread preempts it. The record is
 * "instructions involuntary-switches efficiency-core-instructions". */
#include <crt_externs.h>
#include <libproc.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <mach-o/dyld.h>
#include <pthread/qos.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

/* `_POSIX_SPAWN_DISABLE_ASLR`, from xnu's spawn_private.h. */
#define DISABLE_ASLR 0x0100

static char record[1024];
static struct rusage_info_v6 start;
static long start_switches;

static struct rusage_info_v6 usage(void) {
  struct rusage_info_v6 info = {0};
  proc_pid_rusage(getpid(), RUSAGE_INFO_V6, (rusage_info_t *)&info);
  return info;
}

/* Asks for a performance core and spins, for at most a second, until a stretch
 * of the spin ran on performance cores alone. A new process starts on an
 * efficiency core and moves once the scheduler sees its load. */
static void await_performance_core(void) {
  pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
  uint64_t deadline = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + 1000000000ull;
  while (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < deadline) {
    struct rusage_info_v6 before = usage();
    for (volatile int i = 0; i < 20000; i++) {
    }
    struct rusage_info_v6 after = usage();
    if (after.ri_instructions - before.ri_instructions ==
        after.ri_pinstructions - before.ri_pinstructions)
      return;
  }
}

/* Moves the thread into the real-time band, above every timesharing thread,
 * with the longest slice the kernel allows, 50 ms. The kernel gives it a
 * deadline only once it wakes, and without one any other real-time thread
 * preempts it, so it sleeps briefly. */
static void take_real_time(void) {
  mach_timebase_info_data_t base;
  mach_timebase_info(&base);
  uint32_t slice = (uint32_t)(50000000ull * base.denom / base.numer);
  thread_time_constraint_policy_data_t policy = {
      .period = 0, .computation = slice, .constraint = slice, .preemptible = 0};
  thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY,
                    (thread_policy_t)&policy, THREAD_TIME_CONSTRAINT_POLICY_COUNT);
  usleep(100);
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
  await_performance_core();
  take_real_time();
  await_performance_core();
  start_switches = switches();
  start = usage();
}

__attribute__((destructor)) static void counted_end(void) {
  if (!record[0]) return;
  struct rusage_info_v6 end = usage();
  long s = switches();
  FILE *f = fopen(record, "w");
  if (!f) return;
  uint64_t all = end.ri_instructions - start.ri_instructions;
  fprintf(f, "%llu %ld %llu\n", all, s - start_switches,
          all - (end.ri_pinstructions - start.ri_pinstructions));
  fclose(f);
}
