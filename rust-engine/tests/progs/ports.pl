# What a program gets from `localhost:*` (SPEC 2.4, decision 0050): each line is tried
# free and held. With a port as its argument it is a server on every address instead.
use strict; use warnings; use Socket qw(:all); use Errno;
sub try_ { my ($name, $f) = @_; my $ok = eval { $f->() }; print "$name:", ($ok ? "yes" : "no"), " "; }
sub on { my ($addr, $bind) = @_; my $six = $addr =~ /:/;
  socket(my $s, $six ? AF_INET6 : AF_INET, SOCK_STREAM, 0) or die;
  setsockopt($s, 41, $^O eq 'darwin' ? 27 : 26, pack("i", 0)) if $six;
  if ($bind) { my $a = inet_pton($six ? AF_INET6 : AF_INET, $addr); bind($s, $six ? pack_sockaddr_in6($bind - 1, $a) : pack_sockaddr_in($bind - 1, $a)) or die; }
  listen($s, 5) or die; $s }
sub port { my $n = getsockname($_[0]); (sockaddr_family($n) == AF_INET6 ? unpack_sockaddr_in6($n) : unpack_sockaddr_in($n))[0] }
sub to { my ($port, $ip) = @_; socket(my $c, AF_INET, SOCK_STREAM, 0) or die; connect($c, pack_sockaddr_in($port, inet_aton($ip))) }
$| = 1;
if (@ARGV > 1) {
  my $s = on($ARGV[1], $ARGV[0] + 1);
  local $SIG{ALRM} = sub { print "\"over\"\n"; exit };
  alarm 3;
  while (accept(my $c, $s)) { syswrite($c, "hi"); close($c) }
}
my $other = $ARGV[0];
print '"';
try_("own", sub { to(port(on("127.0.0.1", 1)), "127.0.0.1") });
try_("no-address", sub { to(port(on("0.0.0.0", 1)), "127.0.0.1") });
try_("no-address-6", sub { to(port(on("::", 1)), "127.0.0.1") });
try_("unbound", sub { to(port(on("0.0.0.0", 0)), "127.0.0.1") });
try_("another", sub { to($other, "127.0.0.1") });
try_("name", sub { my ($e, @a) = getaddrinfo("localhost", "80", { socktype => SOCK_STREAM }); !$e && @a });
try_("udp", sub { socket(my $u, AF_INET, SOCK_DGRAM, 0) or die; bind($u, pack_sockaddr_in(0, inet_aton("127.0.0.1"))) });
# An address of no machine (TEST-NET-1): held, the system says no at once; free, it is tried.
{ socket(my $c, AF_INET, SOCK_STREAM, 0) or die; local $SIG{ALRM} = sub { }; alarm 1;
  my $denied = !connect($c, pack_sockaddr_in(80, inet_aton("192.0.2.1"))) && ($!{EPERM} || $!{EACCES}); alarm 0;
  print "remote:", ($denied ? "denied" : "tried"), " " }
try_("far", sub { to($other, "127.0.0.2") }) if $^O eq 'linux';
print "\"\n";
