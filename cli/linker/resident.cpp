// lld, started once and asked for many links (cli/src/build/resident.rs).
//
// One program, two names. Named `<linker>-resident` (`ld64.lld-resident` on
// macOS, `ld.lld-resident` on Linux) it serves links, as below. Under any
// other name it is the linker itself, lld's Mach-O linker on macOS and its ELF
// linker on Linux, so the release archives ship it once as `ld64.lld` or
// `ld.lld` with the resident name beside it.
//
// `ld64.lld` spends about 146M instructions before it reads its first
// argument, loading `libLLVM.dylib` and running its static initializers. A
// link of a bench program is about 470M instructions after that, so a build of
// a dozen programs spent a quarter of its linking starting the linker.
//
// The resident form pays that start once. It reads link requests on standard
// input and forks a child for each, which links and exits as the linker would.
// The parent never links, so every child starts from the same untouched state
// and no link can see what an earlier one left behind. A fork costs about 3M
// instructions.
//
// A request is a count, then that many strings, each ended by a NUL: the
// directory to link in, then the arguments the linker would be given, without
// its own name. The reply is one byte, 0 when the link succeeded, then two
// little-endian 64-bit counts of what the link cost: instructions and CPU
// nanoseconds, the child's and this process's own since the last reply. Its
// own start is in the first. Linux doesn't count instructions, so there the
// first count is 0. `buri` charges them to its profile, since it never reaps
// the children itself. What the linker prints is dropped: a failed link is run
// again through the C driver, which reports it. The program exits when
// standard input closes.
//
// Built from the same lld libraries as the linker it stands beside, so a link
// through it writes the same bytes: by the flake and CI's `test-tools` beside
// their `ld64.lld`, and by `.github/linker.sh` for the release archives.

#include "lld/Common/Driver.h"
#include "llvm/Support/raw_ostream.h"

#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <string>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#include <vector>

#ifdef __APPLE__
#include <libproc.h>
#include <mach/mach_time.h>
LLD_HAS_DRIVER(macho)
static bool lld_link(const std::vector<const char *> &args) {
  return lld::macho::link(args, llvm::outs(), llvm::errs(), true, false);
}
#else
LLD_HAS_DRIVER(elf)
static bool lld_link(const std::vector<const char *> &args) {
  return lld::elf::link(args, llvm::outs(), llvm::errs(), true, false);
}
#endif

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

// What a process has cost so far: instructions and CPU nanoseconds.
struct Cost {
  uint64_t instructions = 0, ns = 0;
};

#ifdef __APPLE__
static Cost cost_of(pid_t pid) {
  rusage_info_v4 info;
  if (proc_pid_rusage(pid, RUSAGE_INFO_V4, reinterpret_cast<rusage_info_t *>(&info)) != 0) return {};
  mach_timebase_info_data_t base;
  mach_timebase_info(&base);
  uint64_t ticks = info.ri_user_time + info.ri_system_time;
  return {info.ri_instructions, ticks * base.numer / (base.denom ? base.denom : 1)};
}

static Cost own_cost() { return cost_of(getpid()); }

// Waits for child `pid`: whether it linked, and what it cost.
static bool reap(pid_t pid, Cost &cost) {
  // Read before the child is reaped, while the kernel still holds it.
  siginfo_t info;
  while (waitid(P_PID, pid, &info, WEXITED | WNOWAIT) < 0 && errno == EINTR) {
  }
  cost = cost_of(pid);
  int status = 0;
  while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {
  }
  return WIFEXITED(status) && WEXITSTATUS(status) == 0;
}
#else
static uint64_t ns_of(const rusage &usage) {
  auto ns = [](const timeval &t) {
    return static_cast<uint64_t>(t.tv_sec) * 1000000000 + static_cast<uint64_t>(t.tv_usec) * 1000;
  };
  return ns(usage.ru_utime) + ns(usage.ru_stime);
}

static Cost own_cost() {
  rusage usage;
  if (getrusage(RUSAGE_SELF, &usage) != 0) return {};
  return {0, ns_of(usage)};
}

static bool reap(pid_t pid, Cost &cost) {
  rusage usage;
  int status = 0;
  pid_t reaped;
  while ((reaped = wait4(pid, &status, 0, &usage)) < 0 && errno == EINTR) {
  }
  if (reaped == pid) cost = {0, ns_of(usage)};
  return reaped == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0;
}
#endif

static void put(uint64_t n) {
  for (int i = 0; i < 8; i++) putchar(static_cast<int>((n >> (8 * i)) & 0xff));
}

static int serve(const char *linker) {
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
      std::vector<const char *> args{linker};
      for (size_t i = 1; i < fields.size(); i++) args.push_back(fields[i].c_str());
      // `exitEarly`, as the linker runs: the child exits without freeing.
      _exit(lld_link(args) ? 0 : 1);
    }
    Cost child;
    if (pid > 0 && reap(pid, child)) linked = 0;
    Cost own = own_cost();
    putchar(linked);
    put(child.instructions + own.instructions - reported.instructions);
    put(child.ns + own.ns - reported.ns);
    reported = own;
    fflush(stdout);
  }
  return 0;
}

int main(int argc, char **argv) {
  std::string name = argc > 0 ? argv[0] : "";
  const std::string suffix = "-resident";
  if (name.size() >= suffix.size() && name.compare(name.size() - suffix.size(), suffix.size(), suffix) == 0) {
    name.resize(name.size() - suffix.size());
    return serve(name.c_str());
  }
  std::vector<const char *> args(argv, argv + argc);
  return lld_link(args) ? 0 : 1;
}
