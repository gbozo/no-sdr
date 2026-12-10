//! UDP multicast plumbing.
//!
//! ka9q-radio puts all signal and control traffic on IP multicast.  This
//! module wraps the socket options the C code uses: address/port reuse,
//! `IP_MULTICAST_IF`, TTL, TOS, loopback, `SO_BINDTODEVICE`, and optional
//! source-specific multicast joins.

use std::ffi::CString;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};

use socket2::{Domain, Protocol, Socket, Type};

use crate::{Error, Result};

/// Default Expedited Forwarding DSCP (`46 << 2`).
pub const DEFAULT_IP_TOS: i32 = 46 << 2;
static IP_TOS: AtomicI32 = AtomicI32::new(DEFAULT_IP_TOS);

/// Override the IP TOS byte used by subsequently created UDP sockets.
pub fn set_default_tos(tos: i32) {
    IP_TOS.store(tos, Ordering::Relaxed);
}

fn default_tos() -> i32 {
    IP_TOS.load(Ordering::Relaxed)
}

/// A UDP sender (unicast or multicast) with the ka9q-radio socket options.
#[derive(Debug)]
pub struct UdpSender {
    socket: UdpSocket,
    dest: SocketAddr,
    pub ttl: u8,
    pub loopback: bool,
    /// Interface named in the configuration, kept so a TTL change across zero
    /// can rebuild the socket with the right `SO_BINDTODEVICE`/`IP_MULTICAST_IF`
    /// settings.
    iface: Option<String>,
}

impl UdpSender {
    /// Create a sender to `dest`.
    ///
    /// `ttl == 0` is host-local in the C code: the output group is joined and
    /// the socket is directed at loopback regardless of `iface`.  For a
    /// positive TTL the output group is joined too, so IGMP-snooping switches
    /// and local listeners see our own transmissions.
    pub fn new(dest: SocketAddr, ttl: u8, loopback: bool, iface: Option<&str>) -> Result<Self> {
        Self::with_source_port(dest, ttl, loopback, iface, 0)
    }

    /// Like [`UdpSender::new`], but tries to bind the local source port
    /// `port` (0 = ephemeral).  Used when a TTL change rebuilds the socket so
    /// downstream receivers keep seeing the same source port.
    fn with_source_port(
        dest: SocketAddr,
        ttl: u8,
        loopback: bool,
        iface: Option<&str>,
        port: u16,
    ) -> Result<Self> {
        let socket = Self::open(dest, ttl, loopback, iface, port)?;
        Ok(Self {
            socket,
            dest,
            ttl,
            loopback,
            iface: iface.map(str::to_string),
        })
    }

    fn open(
        dest: SocketAddr,
        ttl: u8,
        loopback: bool,
        iface: Option<&str>,
        bind_port: u16,
    ) -> Result<UdpSocket> {
        let domain = if dest.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        if dest.is_ipv4() {
            socket.set_multicast_ttl_v4(ttl as u32)?;
            socket.set_multicast_loop_v4(loopback)?;
        } else {
            set_multicast_hops(&socket, ttl as u32)?;
            socket.set_multicast_loop_v6(loopback)?;
        }
        // TTL 0 never leaves the host, so direct output at loopback even when
        // the configuration names a network interface (`output_mcast()` in C
        // ignores iface in that case).  `IP_MULTICAST_IF` is enough; do not
        // bind to the device there, which would require CAP_NET_RAW.
        let egress = egress_iface(dest, ttl, iface);
        let bind_iface = if ttl == 0 && dest.ip().is_multicast() {
            None
        } else {
            iface
        };
        bind_to_iface(&socket, bind_iface)?;
        let bind_addr: SocketAddr = if dest.is_ipv4() {
            SocketAddr::from(([0, 0, 0, 0], bind_port))
        } else {
            SocketAddr::from(([0u16; 8], bind_port))
        };
        socket.bind(&bind_addr.into())?;
        set_tos(&socket, default_tos())?;
        let socket: UdpSocket = socket.into();
        if dest.ip().is_multicast() {
            set_multicast_interface(&socket, dest, egress)?;
            // Subscribe to our own output group.  The C code does this to keep
            // IGMP snooping switches from discarding unknown groups; a failure
            // is not fatal (it is often EADDRINUSE when several channels share
            // a group).
            let _ = join_group(&socket, dest, egress);
        }
        Ok(socket)
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn dest(&self) -> SocketAddr {
        self.dest
    }

    /// Interface the socket was configured with (if any).
    ///
    /// Used by `ChannelRuntime::rebuild` to decide whether the bound socket
    /// can be reused; a changed interface needs a new `SO_BINDTODEVICE`/
    /// `IP_MULTICAST_IF` setup.
    pub fn iface(&self) -> Option<&str> {
        self.iface.as_deref()
    }

    pub fn socket(&self) -> &UdpSocket {
        &self.socket
    }

    pub fn send(&self, data: &[u8]) -> io::Result<usize> {
        self.socket.send_to(data, self.dest)
    }

    pub fn send_to(&self, data: &[u8], dest: &SocketAddr) -> io::Result<usize> {
        self.socket.send_to(data, dest)
    }

    /// Change the multicast TTL.
    ///
    /// Crossing zero (host-local <-> network-wide) changes both the egress
    /// interface and the interface the output group is joined on, so the
    /// socket is rebuilt in that case.
    pub fn set_ttl(&mut self, ttl: u8) -> io::Result<()> {
        let local_before = self.ttl == 0;
        let local_after = ttl == 0;
        if local_before != local_after && self.dest.ip().is_multicast() {
            // Keep the local source port stable for SAP/RTCP/downstream
            // receivers.  SO_REUSEADDR lets the replacement bind the same
            // port while the old socket is still open; fall back to an
            // ephemeral port if the platform refuses.
            let port = self
                .socket
                .local_addr()
                .map(|a| a.port())
                .unwrap_or_default();
            let fresh =
                Self::with_source_port(self.dest, ttl, self.loopback, self.iface.as_deref(), port)
                    .or_else(|_| {
                        Self::with_source_port(
                            self.dest,
                            ttl,
                            self.loopback,
                            self.iface.as_deref(),
                            0,
                        )
                    })
                    .map_err(|e| io::Error::other(e.to_string()))?;
            *self = fresh;
            return Ok(());
        }
        self.ttl = ttl;
        if self.dest.is_ipv4() {
            self.socket.set_multicast_ttl_v4(ttl as u32)
        } else {
            set_multicast_hops(&self.socket, ttl as u32)
        }
    }

    pub fn set_dest(&mut self, dest: SocketAddr) -> io::Result<()> {
        self.dest = dest;
        if dest.ip().is_multicast() {
            let egress = egress_iface(dest, self.ttl, self.iface.as_deref());
            set_multicast_interface(&self.socket, dest, egress)?;
            let _ = join_group(&self.socket, dest, egress);
        }
        Ok(())
    }
}

/// Interface to use for multicast output.
///
/// A zero TTL is host-local: the C `output_mcast()` ignores the configured
/// interface, joins the group on loopback and sends there so only local
/// receivers get the traffic.
fn egress_iface<'a>(dest: SocketAddr, ttl: u8, iface: Option<&'a str>) -> Option<&'a str> {
    if ttl == 0 && dest.ip().is_multicast() {
        Some(loopback_name())
    } else {
        iface
    }
}

/// Name of the system's loopback interface, found via `getifaddrs` (falling
/// back to `lo`, which is correct on Linux).
fn loopback_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| find_loopback().unwrap_or_else(|| "lo".to_string()))
        .as_str()
}

fn find_loopback() -> Option<String> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return None;
    }
    let mut result = None;
    let mut cur = ifap;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() && ifa.ifa_flags & (libc::IFF_LOOPBACK as libc::c_uint) != 0 {
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) };
            result = Some(name.to_string_lossy().into_owned());
            break;
        }
        cur = unsafe { (*cur).ifa_next };
    }
    unsafe { libc::freeifaddrs(ifap) };
    result
}

/// A UDP receiver.  Multicast groups are joined on construction.
#[derive(Debug)]
pub struct UdpReceiver {
    socket: Arc<UdpSocket>,
    pub group: Option<SocketAddr>,
}

impl UdpReceiver {
    /// Bind to `local` and join `group` if it is a multicast address.
    ///
    /// A multicast receiver joins the group on the requested interface *and*
    /// on loopback (C's `listen_mcast()`), so `SO_BINDTODEVICE` is not used:
    /// it would discard TTL-0 loopback traffic and limit joins to one device.
    /// Device binding is restricted to unicast receivers, where it means
    /// "only accept packets from this interface".
    pub fn bind(local: SocketAddr, group: Option<SocketAddr>, iface: Option<&str>) -> Result<Self> {
        let socket = Self::open(local, iface, receiver_binds_device(group))?;
        let socket: UdpSocket = socket.into();
        if let Some(g) = group {
            join_group_for_input(&socket, g, iface)?;
        }
        Ok(Self {
            socket: Arc::new(socket),
            group,
        })
    }

    /// Open and configure the receiving socket.
    fn open(local: SocketAddr, iface: Option<&str>, bind_device: bool) -> Result<socket2::Socket> {
        let domain = if local.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        set_reuse_port(&socket)?;
        socket.bind(&local.into())?;
        // Large receive buffer for high-rate IQ/FFT streams.
        let _ = socket.set_recv_buffer_size(8 * 1024 * 1024);
        if bind_device {
            bind_to_iface(&socket, iface)?;
        }
        set_tos(&socket, default_tos())?;
        Ok(socket)
    }

    /// Bind to a port on the wildcard address and join `group`.
    pub fn join(group: SocketAddr, iface: Option<&str>) -> Result<Self> {
        let local = match group {
            SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), group.port()),
            SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), group.port()),
        };
        Self::bind(local, Some(group), iface)
    }

    /// Bind and join a multicast group, optionally as source-specific
    /// multicast (SSM).  If the kernel rejects the SSM join (or the source is
    /// not an IPv4 address) this falls back to a normal group join; callers
    /// should still filter incoming packets by source address.
    pub fn bind_source(
        local: SocketAddr,
        group: Option<SocketAddr>,
        source: Option<IpAddr>,
        iface: Option<&str>,
    ) -> Result<Self> {
        let multicast = group.map(|g| g.ip().is_multicast()).unwrap_or(false);
        let socket: UdpSocket = Self::open(local, iface, receiver_binds_device(group))?.into();
        if let Some(g) = group {
            if multicast {
                let ssm = match (g, source) {
                    (SocketAddr::V4(a), Some(IpAddr::V4(s))) => {
                        join_ssm(&socket, *a.ip(), s, iface).is_ok()
                    }
                    _ => false,
                };
                if !ssm {
                    join_group_for_input(&socket, g, iface)?;
                }
            }
        }
        Ok(Self {
            socket: Arc::new(socket),
            group,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn socket(&self) -> &UdpSocket {
        &self.socket
    }

    pub fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(timeout)
    }

    /// Receive one datagram, returning the number of bytes.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.socket.recv_from(buf)
    }

    /// Clone the underlying socket handle.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            socket: Arc::new(self.socket.try_clone()?),
            group: self.group,
        })
    }
}

/// Disable Linux's `IP_MULTICAST_ALL` so a socket only receives multicast
/// groups it has explicitly joined, instead of every group joined by any
/// socket on the host.  No-op on non-Linux platforms.
pub fn set_multicast_all<T: AsRawFd>(socket: &T, enabled: bool) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let value: libc::c_int = enabled as libc::c_int;
        let fd = socket.as_raw_fd();
        let rc = unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_IP,
                libc::IP_MULTICAST_ALL,
                &value as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (socket, enabled);
    }
    Ok(())
}

/// Set the multicast egress interface.
pub fn set_multicast_interface(
    socket: &UdpSocket,
    dest: SocketAddr,
    iface: Option<&str>,
) -> io::Result<()> {
    let iface_addr = iface.and_then(resolve_iface_addr);
    let iface_idx = iface.and_then(iface_index).unwrap_or(0);
    match dest {
        SocketAddr::V4(a) => {
            let ip = match iface_addr {
                Some(IpAddr::V4(ip)) => ip,
                _ => Ipv4Addr::UNSPECIFIED,
            };
            let mreq = libc::ip_mreqn {
                imr_multiaddr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(a.ip().octets()),
                },
                imr_address: libc::in_addr {
                    s_addr: u32::from_ne_bytes(ip.octets()),
                },
                imr_ifindex: iface_idx as libc::c_int,
            };
            let fd = socket.as_raw_fd();
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    libc::IPPROTO_IP,
                    libc::IP_MULTICAST_IF,
                    &mreq as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::ip_mreqn>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        SocketAddr::V6(_) => {
            let fd = socket.as_raw_fd();
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    libc::IPPROTO_IPV6,
                    libc::IPV6_MULTICAST_IF,
                    &iface_idx as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::c_uint>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Join a multicast group, optionally on a specific interface.
///
/// An explicitly named interface must resolve; silently joining the default
/// interface would hide a typo in `,iface` (and made a failed join look
/// successful).  `None`, `""` and `"any"` mean the default interface.
pub fn join_group(socket: &UdpSocket, group: SocketAddr, iface: Option<&str>) -> io::Result<()> {
    let iface = iface.filter(|name| !name.is_empty() && *name != "any");
    match group {
        SocketAddr::V4(a) => {
            let if_addr = match iface {
                Some(name) => match resolve_iface_addr(name) {
                    Some(IpAddr::V4(v4)) => v4,
                    Some(IpAddr::V6(_)) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("interface {name} has no IPv4 address"),
                        ))
                    }
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("unknown interface {name}"),
                        ))
                    }
                },
                None => Ipv4Addr::UNSPECIFIED,
            };
            let rc = socket.join_multicast_v4(a.ip(), &if_addr);
            match rc {
                Ok(()) => Ok(()),
                Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => Ok(()),
                Err(e) => Err(e),
            }
        }
        SocketAddr::V6(a) => {
            let idx = match iface {
                Some(name) => iface_index(name).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("unknown interface {name}"),
                    )
                })?,
                None => 0,
            };
            let rc = socket.join_multicast_v6(a.ip(), idx);
            match rc {
                Ok(()) => Ok(()),
                Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
}

/// Join a multicast group for **input**, also joining it on loopback.
///
/// C's `listen_mcast()` joins the requested/default interface *and* loopback,
/// because TTL 0 output is sent over loopback (see `output_mcast()`); without
/// the extra join a local consumer would never see host-local channels.
pub fn join_group_for_input(
    socket: &UdpSocket,
    group: SocketAddr,
    iface: Option<&str>,
) -> io::Result<()> {
    join_group(socket, group, iface)?;
    if group.ip().is_multicast() && !iface_is_loopback(iface) {
        let _ = join_group(socket, group, Some(loopback_name()));
    }
    Ok(())
}

fn iface_is_loopback(iface: Option<&str>) -> bool {
    let Some(name) = iface else { return false };
    name == loopback_name()
        || resolve_iface_addr(name)
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Source-specific multicast join (RFC 3678).  Returns an error when the
/// platform or kernel does not support it.
pub fn join_ssm(
    socket: &UdpSocket,
    group: Ipv4Addr,
    source: Ipv4Addr,
    iface: Option<&str>,
) -> io::Result<()> {
    let local = iface
        .and_then(resolve_iface_addr)
        .and_then(|ip| match ip {
            IpAddr::V4(v4) => Some(v4),
            _ => None,
        })
        .unwrap_or(Ipv4Addr::UNSPECIFIED);
    let mreq = libc::ip_mreq_source {
        imr_multiaddr: libc::in_addr {
            s_addr: u32::from_ne_bytes(group.octets()),
        },
        imr_sourceaddr: libc::in_addr {
            s_addr: u32::from_ne_bytes(source.octets()),
        },
        imr_interface: libc::in_addr {
            s_addr: u32::from_ne_bytes(local.octets()),
        },
    };
    let fd = socket.as_raw_fd();
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_IP,
            libc::IP_ADD_SOURCE_MEMBERSHIP,
            &mreq as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::ip_mreq_source>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Should a receiving socket be bound to `iface` with `SO_BINDTODEVICE`?
///
/// Multicast joins are already per-interface and C also joins the group on
/// loopback (for TTL-0 output), so binding the socket to one device would
/// discard the loopback copy and break host-local receivers.  Unicast
/// receivers keep the restriction: there it really means "this interface
/// only".
fn receiver_binds_device(group: Option<SocketAddr>) -> bool {
    !group.map(|g| g.ip().is_multicast()).unwrap_or(false)
}

/// Bind the socket to a named interface (`SO_BINDTODEVICE`).
pub fn bind_to_iface(socket: &Socket, iface: Option<&str>) -> io::Result<()> {
    let Some(name) = iface else { return Ok(()) };
    if name.is_empty() || name == "any" {
        return Ok(());
    }
    // An IP address is handled through IP_MULTICAST_IF instead.
    if name.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let cname = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let fd = socket.as_raw_fd();
        let rc = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_BINDTODEVICE,
                cname.as_ptr() as *const libc::c_void,
                cname.as_bytes_with_nul().len() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn set_tos(socket: &Socket, tos: i32) -> io::Result<()> {
    let fd = socket.as_raw_fd();
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_IP,
            libc::IP_TOS,
            &tos as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        // Non-fatal (e.g. IPv6-only socket or insufficient privilege).
    }
    Ok(())
}

fn iface_index(name: &str) -> Option<u32> {
    let cname = CString::new(name).ok()?;
    let idx = unsafe { libc::if_nametoindex(cname.as_ptr()) };
    (idx != 0).then_some(idx)
}

fn resolve_iface_addr(name: &str) -> Option<IpAddr> {
    if let Ok(ip) = name.parse::<IpAddr>() {
        return Some(ip);
    }
    // Resolve an interface name to its first address by reading
    // /sys/class/net/<name>/address is not enough; use getifaddrs.
    let cname = CString::new(name).ok()?;
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return None;
    }
    let mut result = None;
    let mut cur = ifap;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() {
            let n = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) };
            if n.to_bytes() == cname.to_bytes() && !ifa.ifa_addr.is_null() {
                let sa = unsafe { &*ifa.ifa_addr };
                match sa.sa_family as i32 {
                    libc::AF_INET => {
                        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                        result = Some(IpAddr::V4(Ipv4Addr::from(
                            sin.sin_addr.s_addr.to_ne_bytes(),
                        )));
                        break;
                    }
                    libc::AF_INET6 => {
                        let sin6 = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
                        result = Some(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr)));
                    }
                    _ => {}
                }
            }
        }
        cur = unsafe { (*cur).ifa_next };
    }
    unsafe { libc::freeifaddrs(ifap) };
    result
}

/// Split a C-style `target[:port][,iface]` specification.
///
/// ka9q-radio's `resolve_mcast()` accepts an optional interface after a comma
/// (`data = 239.1.2.3:5004,eth0`) and callers pass it to the socket setup.
/// Commas cannot appear in an address or a host name, so the last comma is
/// always the separator.
pub fn split_iface_suffix(spec: &str) -> (&str, Option<&str>) {
    match spec.rsplit_once(',') {
        Some((addr, iface)) if !addr.trim().is_empty() => {
            let iface = iface.trim();
            (addr.trim(), (!iface.is_empty()).then_some(iface))
        }
        _ => (spec.trim(), None),
    }
}

/// Parse a multicast/unicast destination with a default port, returning the
/// optional `,iface` suffix separately.
pub fn parse_dest_with_iface(
    spec: &str,
    default_port: u16,
) -> Result<(SocketAddr, Option<String>)> {
    let (spec, iface) = split_iface_suffix(spec);
    let sa = parse_addr(spec, default_port)?;
    Ok((sa, iface.map(str::to_string)))
}

/// Parse a multicast/unicast destination with a default port.
///
/// A C-style trailing `,iface` suffix is accepted and ignored here; use
/// [`parse_dest_with_iface`] when the interface matters.
pub fn parse_dest(spec: &str, default_port: u16) -> Result<SocketAddr> {
    parse_dest_with_iface(spec, default_port).map(|(sa, _)| sa)
}

fn parse_addr(spec: &str, default_port: u16) -> Result<SocketAddr> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(Error::config("empty destination"));
    }
    if let Ok(mut sa) = spec.parse::<SocketAddr>() {
        if sa.port() == 0 {
            sa.set_port(default_port);
        }
        return Ok(sa);
    }
    if let Ok(ip) = spec.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    let with_port = if spec.contains(':') && !spec.contains("::") {
        spec.to_string()
    } else {
        format!("{spec}:{default_port}")
    };
    with_port
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .ok_or_else(|| Error::config(format!("cannot resolve destination {spec}")))
}

/// Per-channel status beacons stay on the channel's data group with the
/// standard status port, while `[global] status` keeps its configured port.
pub fn channel_status_addr(data: SocketAddr) -> SocketAddr {
    let mut sa = data;
    sa.set_port(crate::DEFAULT_STAT_PORT);
    sa
}

/// A status/data channel pair: the main socket for TTL=0 and a second socket
/// for scoped multicast, matching `Output_fd`/`Output_fd0` in the C code.
pub struct OutputChannel {
    pub data: UdpSender,
    pub status: UdpSender,
    pub dest: SocketAddr,
    pub status_dest: SocketAddr,
}

impl OutputChannel {
    pub fn new(
        dest: SocketAddr,
        status_dest: SocketAddr,
        ttl: u8,
        iface: Option<&str>,
    ) -> Result<Self> {
        Ok(Self {
            data: UdpSender::new(dest, ttl, true, iface)?,
            status: UdpSender::new(status_dest, ttl, true, iface)?,
            dest,
            status_dest,
        })
    }
}

/// Convenience: a socket suitable for receiving commands on the multicast
/// control port.
pub fn control_receiver(group: SocketAddr, iface: Option<&str>) -> Result<UdpReceiver> {
    UdpReceiver::join(group, iface)
}

/// Convenience: a socket for sending commands to a control group.
pub fn control_sender(group: SocketAddr, iface: Option<&str>) -> Result<UdpSender> {
    UdpSender::new(group, 0, true, iface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parse_destinations() {
        assert_eq!(parse_dest("239.1.2.3:5004", 5004).unwrap().port(), 5004);
        assert_eq!(parse_dest("239.1.2.3", 5006).unwrap().port(), 5006);
    }

    /// C accepts `target[:port][,iface]`; the suffix must not reach the
    /// resolver but must be reported to the caller.
    #[test]
    fn parse_dest_strips_the_trailing_interface() {
        let (sa, iface) = parse_dest_with_iface("239.1.2.3:5004,eth0", 5006).unwrap();
        assert_eq!(sa, "239.1.2.3:5004".parse::<SocketAddr>().unwrap());
        assert_eq!(iface.as_deref(), Some("eth0"));

        // No suffix, and a bare address with a default port.
        let (sa, iface) = parse_dest_with_iface("239.1.2.3", 5006).unwrap();
        assert_eq!(sa, "239.1.2.3:5006".parse::<SocketAddr>().unwrap());
        assert!(iface.is_none());

        // parse_dest keeps working and ignores the suffix.
        assert_eq!(
            parse_dest("239.1.2.3:5004,lo", 5006).unwrap(),
            "239.1.2.3:5004".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            split_iface_suffix("239.1.2.3:5004"),
            ("239.1.2.3:5004", None)
        );
        assert_eq!(
            split_iface_suffix("239.1.2.3:5004,lo"),
            ("239.1.2.3:5004", Some("lo"))
        );
        assert_eq!(
            split_iface_suffix("239.1.2.3:5004,"),
            ("239.1.2.3:5004", None)
        );
    }

    /// A zero TTL is host-local: the egress interface is loopback even when the
    /// configuration names another one.  Positive TTLs keep the configured
    /// interface.
    #[test]
    fn zero_ttl_sends_on_loopback() {
        let group: SocketAddr = "239.1.2.3:5004".parse().unwrap();
        assert_eq!(egress_iface(group, 0, Some("eth0")), Some(loopback_name()));
        assert_eq!(egress_iface(group, 1, Some("eth0")), Some("eth0"));
        assert_eq!(egress_iface(group, 3, None), None);
        // Unicast is unaffected by the multicast TTL rule.
        let unicast: SocketAddr = "192.0.2.1:5004".parse().unwrap();
        assert_eq!(egress_iface(unicast, 0, Some("eth0")), Some("eth0"));
    }

    #[test]
    fn channel_status_stays_on_the_data_group_at_5006() {
        let data: SocketAddr = "239.9.9.9:5004".parse().unwrap();
        assert_eq!(
            channel_status_addr(data),
            "239.9.9.9:5006".parse::<SocketAddr>().unwrap()
        );
    }

    /// A TTL-0 sender reaches a receiver that joined the group on loopback,
    /// and crossing zero in either direction rebuilds the socket so the
    /// loopback egress and membership are reapplied.
    #[test]
    fn ttl_crossing_zero_reapplies_loopback_output() {
        let group0: SocketAddr = "239.255.42.42:0".parse().unwrap();
        let recv = UdpReceiver::join(group0, Some("127.0.0.1")).unwrap();
        recv.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let port = recv.local_addr().unwrap().port();
        let group = SocketAddr::new(group0.ip(), port);

        let mut sender = UdpSender::new(group, 0, true, None).unwrap();
        sender.send(b"ttl0").unwrap();
        let mut buf = [0u8; 32];
        let (n, _) = recv.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"ttl0");

        // TTL 0 -> 1 -> 0: the second packet must still arrive on loopback,
        // and the rebuilt socket keeps its local source port.
        let source_port = sender.local_addr().unwrap().port();
        sender.set_ttl(1).unwrap();
        assert_eq!(sender.ttl, 1);
        assert_eq!(sender.local_addr().unwrap().port(), source_port);
        sender.set_ttl(0).unwrap();
        assert_eq!(sender.ttl, 0);
        assert_eq!(sender.local_addr().unwrap().port(), source_port);
        sender.send(b"again").unwrap();
        let (n, _) = recv.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"again");
    }

    /// C's `listen_mcast()` joins loopback too, so a local consumer that only
    /// names the default interface still receives host-local (TTL 0) output.
    #[test]
    fn ttl_zero_output_reaches_a_default_interface_receiver() {
        let group0: SocketAddr = "239.255.42.43:0".parse().unwrap();
        let recv = UdpReceiver::join(group0, None).unwrap();
        recv.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let port = recv.local_addr().unwrap().port();
        let group = SocketAddr::new(group0.ip(), port);

        let sender = UdpSender::new(group, 0, true, None).unwrap();
        sender.send(b"local").unwrap();
        let mut buf = [0u8; 32];
        let (n, _) = recv.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"local");
    }

    /// C's `listen_mcast()` joins per interface and on loopback; binding the
    /// receiving socket with `SO_BINDTODEVICE` would throw the loopback copy
    /// away (and break TTL-0 channels).  Only unicast receivers keep the
    /// device restriction.
    #[test]
    fn only_unicast_receivers_bind_to_a_device() {
        let group: SocketAddr = "239.1.2.3:5004".parse().unwrap();
        let unicast: SocketAddr = "192.0.2.1:5004".parse().unwrap();
        assert!(!receiver_binds_device(Some(group)));
        assert!(receiver_binds_device(Some(unicast)));
        assert!(receiver_binds_device(None));
    }

    /// A named receive interface must resolve instead of silently falling
    /// back to the default interface.  `"any"` keeps meaning "default".
    #[test]
    fn unknown_multicast_interface_is_an_error() {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let group: SocketAddr = "239.1.2.3:5004".parse().unwrap();
        let err = join_group(&socket, group, Some("nosuchif0")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(join_group(&socket, group, Some("any")).is_ok());
    }

    /// A receiver configured with a real (non-loopback) interface still hears
    /// TTL-0 output, which is sent over loopback.  Before device binding was
    /// restricted to unicast, `SO_BINDTODEVICE` filtered that packet out.
    #[cfg(target_os = "linux")]
    #[test]
    fn iface_configured_multicast_receiver_hears_ttl_zero_loopback() {
        let Some(iface) = non_loopback_iface_with_ipv4() else {
            return; // No usable secondary interface in this environment.
        };
        let group0: SocketAddr = "239.255.42.44:0".parse().unwrap();
        let recv = UdpReceiver::join(group0, Some(&iface)).unwrap();
        recv.set_read_timeout(Some(Duration::from_millis(1_000)))
            .unwrap();
        let port = recv.local_addr().unwrap().port();
        let group = SocketAddr::new(group0.ip(), port);

        // TTL 0 ignores the configured interface and sends on loopback.
        let sender = UdpSender::new(group, 0, true, Some(&iface)).unwrap();
        sender.send(b"loopback").unwrap();
        let mut buf = [0u8; 32];
        let (n, _) = recv.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"loopback");
    }

    #[cfg(target_os = "linux")]
    fn non_loopback_iface_with_ipv4() -> Option<String> {
        let entries = std::fs::read_dir("/sys/class/net").ok()?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if iface_is_loopback(Some(&name)) {
                continue;
            }
            if matches!(resolve_iface_addr(&name), Some(IpAddr::V4(_))) {
                return Some(name);
            }
        }
        None
    }
}

/// Set IPv6 multicast hop count via libc (std/socket2 lack this setter).
fn set_multicast_hops<T: AsRawFd>(socket: &T, hops: u32) -> io::Result<()> {
    let fd = socket.as_raw_fd();
    let hops: libc::c_int = hops as libc::c_int;
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_IPV6,
            libc::IPV6_MULTICAST_HOPS,
            &hops as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Enable SO_REUSEPORT where available so several readers can join the same
/// multicast group and port (radiod plus control/monitor tools).
fn set_reuse_port<T: AsRawFd>(socket: &T) -> io::Result<()> {
    let fd = socket.as_raw_fd();
    let one: libc::c_int = 1;
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEPORT,
            &one as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        // SO_REUSEPORT may be unavailable; SO_REUSEADDR still helps.
    }
    Ok(())
}
