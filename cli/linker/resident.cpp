// `ld64.lld-resident`: lld's Mach-O linker, started once and asked for many
// links (cli/src/build/resident.rs).
//
// `ld64.lld` spends about 146M instructions before it reads its first
// argument, loading `libLLVM.dylib` and running its static initializers. A
// link of a bench program is about 470M instructions after that, so a build of
// a dozen programs spent a quarter of its linking starting the linker.
//
// This program pays that start once. It reads link requests on standard input
// and forks a child for each, which links and exits as `ld64.lld` would. The
// parent never links, so every child starts from the same untouched state and
// no link can see what an earlier one left behind. A fork costs about 3M
// instructions.
//
// A request is a count, then that many strings, each ended by a NUL: the
// directory to link in, then the arguments `ld64.lld` would be given, without
// its own name. The reply is one byte, 0 when the link succeeded, then two
// little-endian 64-bit counts of what the link cost: instructions and CPU
// nanoseconds, the child's and this process's own since the last reply. Its
// own start is in the first. `buri` charges them to its profile, since it
// never reaps the children itself. What the linker prints is dropped: a failed
// link is run again through the C driver, which reports it. The program exits
// when standard input closes.
//
// Built by the flake beside the `ld64.lld` it is the same linker as, from the
// same lld libraries, so a link through it writes the same bytes.

#include "lld/Common/Driver.h"
#include "llvm/Support/raw_ostream.h"

#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstdint>
#include <fcntl.h>
#include <libproc.h>
#include <mach/mach_time.h>
#include <string>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#include <vector>

LLD_HAS_DRIVER(macho)

// One NUL-ended string from standard input, or false at its end.
static bool field(std::string &out) {
  out.clear();
  for (;;) {
    int c = getchar();
    if (c == EOF) return false;
    if (c == 0) return true;
    out.push_back(static_cast<char>(c));
  }
}

// A process's instructions and CPU nanoseconds so far, or zeros.
struct Cost {
  uint64_t instructions = 0, ns = 0;
};

static Cost cost_of(pid_t pid) {
  rusage_info_v4 info;
  if (proc_pid_rusage(pid, RUSAGE_INFO_V4, reinterpret_cast<rusage_info_t *>(&info)) != 0) return {};
  mach_timebase_info_data_t base;
  mach_timebase_info(&base);
  uint64_t ticks = info.ri_user_time + info.ri_system_time;
  return {info.ri_instructions, ticks * base.numer / (base.denom ? base.denom : 1)};
}

static void put(uint64_t n) {
  for (int i = 0; i < 8; i++) putchar(static_cast<int>((n >> (8 * i)) & 0xff));
}

int main() {
  std::string text;
  Cost reported;
  while (field(text)) {
    long count = std::strtol(text.c_str(), nullptr, 10);
    std::vector<std::string> fields;
    for (long i = 0; i < count; i++) {
      if (!field(text)) return 0;
      fields.push_back(text);
    }
    char linked = 1;
    pid_t pid = fields.empty() ? -1 : fork();
    if (pid == 0) {
      int null = open("/dev/null", O_RDWR);
      dup2(null, 0);
      dup2(null, 1);
      dup2(null, 2);
      if (chdir(fields[0].c_str()) != 0) _exit(1);
      std::vector<const char *> args{"ld64.lld"};
      for (size_t i = 1; i < fields.size(); i++) args.push_back(fields[i].c_str());
      // `exitEarly`, as `ld64.lld` runs: the child exits without freeing.
      bool ok = lld::macho::link(args, llvm::outs(), llvm::errs(), true, false);
      _exit(ok ? 0 : 1);
    }
    Cost child;
    if (pid > 0) {
      // Read before the child is reaped, while the kernel still holds it.
      siginfo_t info;
      while (waitid(P_PID, pid, &info, WEXITED | WNOWAIT) < 0 && errno == EINTR) {
      }
      child = cost_of(pid);
      int status = 0;
      while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {
      }
      if (WIFEXITED(status) && WEXITSTATUS(status) == 0) linked = 0;
    }
    Cost own = cost_of(getpid());
    putchar(linked);
    put(child.instructions + own.instructions - reported.instructions);
    put(child.ns + own.ns - reported.ns);
    reported = own;
    fflush(stdout);
  }
  return 0;
}
