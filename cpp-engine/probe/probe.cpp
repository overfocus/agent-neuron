// Probe: does FTLC give a C++ neuron engine what the Rust engine leans on?
// Build and run: ftlc -o probe probe.cpp && ./probe   (or: g++ -std=c++23 -o probe probe.cpp && ./probe)
// Linux x86-64 only: the kernel calls below use that architecture's numbers.
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <format>
#include <fstream>
#include <map>
#include <mutex>
#include <optional>
#include <regex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/ioctl.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <unistd.h>

extern char** environ;

static int fails = 0;
static std::string scratch;  // a directory of its own, made in main
static void report(const char* name, bool ok, const std::string& note = "") {
    std::printf("%-34s %s%s%s\n", name, ok ? "ok  " : "FAIL", note.empty() ? "" : "  ", note.c_str());
    if (!ok) fails++;
}

// ---- headers ---------------------------------------------------------------
static void headers() {
    std::puts("== headers");
#if __has_include(<sys/prctl.h>)
    std::printf("  header %-28s present\n", "<sys/prctl.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/prctl.h>");
#endif
#if __has_include(<linux/seccomp.h>)
    std::printf("  header %-28s present\n", "<linux/seccomp.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<linux/seccomp.h>");
#endif
#if __has_include(<linux/filter.h>)
    std::printf("  header %-28s present\n", "<linux/filter.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<linux/filter.h>");
#endif
#if __has_include(<linux/landlock.h>)
    std::printf("  header %-28s present\n", "<linux/landlock.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<linux/landlock.h>");
#endif
#if __has_include(<linux/audit.h>)
    std::printf("  header %-28s present\n", "<linux/audit.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<linux/audit.h>");
#endif
#if __has_include(<sys/mount.h>)
    std::printf("  header %-28s present\n", "<sys/mount.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/mount.h>");
#endif
#if __has_include(<sys/ioctl.h>)
    std::printf("  header %-28s present\n", "<sys/ioctl.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/ioctl.h>");
#endif
#if __has_include(<linux/fs.h>)
    std::printf("  header %-28s present\n", "<linux/fs.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<linux/fs.h>");
#endif
#if __has_include(<sys/epoll.h>)
    std::printf("  header %-28s present\n", "<sys/epoll.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/epoll.h>");
#endif
#if __has_include(<sys/signalfd.h>)
    std::printf("  header %-28s present\n", "<sys/signalfd.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/signalfd.h>");
#endif
#if __has_include(<sys/pidfd.h>)
    std::printf("  header %-28s present\n", "<sys/pidfd.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/pidfd.h>");
#endif
#if __has_include(<sys/un.h>)
    std::printf("  header %-28s present\n", "<sys/un.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/un.h>");
#endif
#if __has_include(<sys/statfs.h>)
    std::printf("  header %-28s present\n", "<sys/statfs.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/statfs.h>");
#endif
#if __has_include(<sys/xattr.h>)
    std::printf("  header %-28s present\n", "<sys/xattr.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<sys/xattr.h>");
#endif
#if __has_include(<pty.h>)
    std::printf("  header %-28s present\n", "<pty.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<pty.h>");
#endif
#if __has_include(<zlib.h>)
    std::printf("  header %-28s present\n", "<zlib.h>");
#else
    std::printf("  header %-28s MISSING (read as empty)\n", "<zlib.h>");
#endif
}

// ---- processes -------------------------------------------------------------
static void processes() {
    std::puts("== processes");
    int out[2], in[2];
    bool ok = pipe2(out, O_CLOEXEC) == 0 && pipe2(in, O_CLOEXEC) == 0;
    pid_t pid = fork();
    if (pid == 0) {
        dup2(in[0], 0); dup2(out[1], 1);
        execlp("tr", "tr", "a-z", "A-Z", (char*)nullptr);
        _exit(127);
    }
    close(in[0]); close(out[1]);
    write(in[1], "neuron\n", 7); close(in[1]);
    char buf[64] = {};
    ssize_t n = read(out[0], buf, sizeof buf - 1);
    int st = 0; waitpid(pid, &st, 0);
    report("fork+exec+pipes", ok && n > 0 && std::string(buf) == "NEURON\n" && WIFEXITED(st) && WEXITSTATUS(st) == 0);

    pid_t sp; const char* argv[] = {"sh", "-c", "exit 7", nullptr};
    int rc = posix_spawnp(&sp, "sh", nullptr, nullptr, (char**)argv, environ);
    waitpid(sp, &st, 0);
    report("posix_spawnp + exit code", rc == 0 && WEXITSTATUS(st) == 7);

    // poll with timeout on a child that sleeps, then kill its process group
    int p[2]; pipe(p);
    pid = fork();
    if (pid == 0) { setpgid(0, 0); close(p[0]); execlp("sleep", "sleep", "5", (char*)nullptr); _exit(127); }
    setpgid(pid, pid); close(p[1]);
    pollfd fd{p[0], POLLIN, 0};
    auto t0 = std::chrono::steady_clock::now();
    int pr = poll(&fd, 1, 200);
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
    kill(-pid, SIGKILL); waitpid(pid, &st, 0);
    report("poll timeout + killpg", pr == 0 && ms >= 190 && ms < 1000 && WIFSIGNALED(st) && WTERMSIG(st) == SIGKILL,
           std::format("{} ms", ms));

    static std::atomic<int> chld{0};
    struct sigaction sa{}; sa.sa_handler = [](int) { chld++; }; sigaction(SIGCHLD, &sa, nullptr);
    pid = fork(); if (pid == 0) _exit(0);
    waitpid(pid, &st, 0);
    report("sigaction SIGCHLD", chld.load() >= 1);
    signal(SIGCHLD, SIG_DFL);

    rlimit rl{}; report("getrlimit", getrlimit(RLIMIT_NOFILE, &rl) == 0, std::format("nofile {}", rl.rlim_cur));

    int sv[2]; report("socketpair", socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sv) == 0);
}

// ---- raw kernel calls (what the hold uses) ---------------------------------
static void kernel() {
    std::puts("== raw kernel calls");
    long pidfd = syscall(434 /*pidfd_open*/, (long)getpid(), 0L);
    report("syscall(pidfd_open)", pidfd >= 0, pidfd < 0 ? strerror(errno) : "");
    long abi = syscall(444 /*landlock_create_ruleset*/, 0L, 0L, 1L /*VERSION*/);
    report("syscall(landlock abi)", abi > 0, abi > 0 ? std::format("abi {}", abi) : strerror(errno));

    // In a child: no_new_privs, landlock ruleset that forbids all writes, seccomp
    // filter that makes getppid fail with EPERM. Then check both took effect.
    pid_t pid = fork();
    if (pid == 0) {
        int code = 0;
        if (syscall(157 /*SYS_prctl via raw*/, 38L /*PR_SET_NO_NEW_PRIVS*/, 1L, 0L, 0L, 0L) != 0) _exit(10);
        struct { unsigned long long fs; unsigned long long net; unsigned long long scoped; } attr{(1ULL << 1) /*WRITE_FILE*/, 0, 0};
        long rs = syscall(444, &attr, sizeof(unsigned long long), 0L);
        if (rs < 0) _exit(11);
        if (syscall(446 /*restrict_self*/, rs, 0L) != 0) _exit(12);
        int f = open((scratch + "/landlock-should-fail").c_str(), O_WRONLY | O_CREAT | O_TRUNC, 0600);
        if (f >= 0) code |= 1;  // landlock did not hold
        // seccomp: BPF program "if nr == getppid return ERRNO(EPERM) else allow"
        struct sock_filter { unsigned short code; unsigned char jt, jf; unsigned int k; };
        sock_filter prog[] = {
            {0x20, 0, 0, 0},            // ld [nr]
            {0x15, 0, 1, 110},          // jeq getppid
            {0x06, 0, 0, 0x00050000 | 1},  // ret ERRNO(EPERM)
            {0x06, 0, 0, 0x7fff0000},   // ret ALLOW
        };
        struct { unsigned short len; sock_filter* f; } fprog{4, prog};
        if (syscall(317 /*seccomp*/, 1L /*SET_MODE_FILTER*/, 0L, &fprog) != 0) _exit(13);
        errno = 0;
        long r = syscall(110 /*getppid*/);
        if (!(r == -1 && errno == EPERM)) code |= 2;
        _exit(code);
    }
    int st = 0; waitpid(pid, &st, 0);
    int c = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
    report("landlock forbids write (child)", c >= 0 && c < 10 && !(c & 1), std::format("child exit {}", c));
    report("seccomp filter takes effect", c >= 0 && c < 10 && !(c & 2));

    long fl = 0; int f = open("/tmp", O_RDONLY);
    report("ioctl(FS_IOC_GETFLAGS)", ioctl(f, 0x80086601UL, &fl) == 0 || errno == ENOTTY || errno == EOPNOTSUPP,
           strerror(errno));
    close(f);
}

// ---- network ---------------------------------------------------------------
static void network() {
    std::puts("== network");
    int s = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
    sockaddr_in a{}; a.sin_family = AF_INET; a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    bind(s, (sockaddr*)&a, sizeof a); listen(s, 4);
    socklen_t len = sizeof a; getsockname(s, (sockaddr*)&a, &len);
    std::thread srv([&] { int c = accept(s, nullptr, nullptr); char b[8]; read(c, b, 4); write(c, "pong", 4); close(c); });
    addrinfo* ai = nullptr; addrinfo hint{}; hint.ai_socktype = SOCK_STREAM;
    int g = getaddrinfo("localhost", std::to_string(ntohs(a.sin_port)).c_str(), &hint, &ai);
    bool ok = false;
    for (auto* p = ai; g == 0 && p; p = p->ai_next) {
        int c = socket(p->ai_family, SOCK_STREAM, 0);
        if (connect(c, p->ai_addr, p->ai_addrlen) == 0) { write(c, "ping", 4); char b[5] = {}; ok = read(c, b, 4) == 4 && std::string(b) == "pong"; close(c); break; }
        close(c);
    }
    srv.join(); close(s); if (ai) freeaddrinfo(ai);
    report("tcp localhost via getaddrinfo", ok);
    ai = nullptr;
    g = getaddrinfo("example.com", "80", &hint, &ai);
    report("getaddrinfo(example.com) [no DNS expected]", true, g == 0 ? "resolved" : gai_strerror(g));
    if (ai) freeaddrinfo(ai);
}

// ---- C++ library -----------------------------------------------------------
static void library() {
    std::puts("== C++ library");
    std::mutex m; std::condition_variable cv; int done = 0; std::atomic<int> sum{0};
    std::vector<std::thread> ts;
    for (int i = 0; i < 8; i++) ts.emplace_back([&, i] { sum += i; std::lock_guard l(m); done++; cv.notify_all(); });
    { std::unique_lock l(m); cv.wait_for(l, std::chrono::seconds(2), [&] { return done == 8; }); }
    for (auto& t : ts) t.join();
    report("std::thread/mutex/condvar/atomic", sum == 28 && done == 8);

    bool caught = false;
    try { throw std::runtime_error("boom"); } catch (const std::exception& e) { caught = std::string(e.what()) == "boom"; }
    report("exceptions", caught);

    namespace fs = std::filesystem;
    auto d = fs::path(scratch) / "fsdir";
    std::error_code ec; fs::remove_all(d, ec); fs::create_directories(d / "a/b");
    std::ofstream(d / "a/b/x.json") << R"({"neurons":[]})";
    int count = 0; for (auto& e : fs::recursive_directory_iterator(d)) count += e.is_regular_file();
    report("std::filesystem", count == 1 && fs::file_size(d / "a/b/x.json") == 14);

    std::regex re(R"(^\$\{(\w+)\}$)"); std::smatch mm; std::string in = "${input}";
    report("std::regex (ECMAScript)", std::regex_match(in, mm, re) && mm[1] == "input");
    report("std::format", std::format("{:>5}|{:.2f}", 42, 3.14159) == "   42|3.14");
    auto now = std::chrono::system_clock::now();
    report("chrono system_clock + format", !std::format("{:%Y-%m-%dT%H:%M:%SZ}", std::chrono::floor<std::chrono::seconds>(now)).empty());
    std::ifstream pf("/proc/self/status"); std::string line; bool pid = false;
    while (std::getline(pf, line)) pid |= line.rfind("Pid:", 0) == 0;
    report("read /proc/self/status", pid);
    report("getenv", std::getenv("HOME") != nullptr);
}

int main() {
    char tmpl[] = "/tmp/ftlc-probe-XXXXXX";
    if (!mkdtemp(tmpl)) { std::perror("mkdtemp"); return 2; }
    scratch = tmpl;
    headers(); processes(); kernel(); network(); library();
    std::error_code ec;
    std::filesystem::remove_all(scratch, ec);
    std::printf("\n%d failure(s)\n", fails);
    return fails != 0;
}
