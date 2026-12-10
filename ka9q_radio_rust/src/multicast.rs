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
use std::sync::Arc;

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
}

impl UdpSender {
    /// Create a sender to `dest`.
    pub fn new(dest: SocketAddr, ttl: u8, loopback: bool, iface: Option<&str>) -> Result<Self> {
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
        bind_to_iface(&socket, iface)?;
        let bind_addr: SocketAddr = if dest.is_ipv4() {
            "0.0.0.0:0".parse().unwrap()
        } else {
            "[::]:0".parse().unwrap()
        };
        socket.bind(&bind_addr.into())?;
        set_tos(&socket, default_tos())?;
        let socket: UdpSocket = socket.into();
        if dest.ip().is_multicast() {
            set_multicast_interface(&socket, dest, iface)?;
        }
        Ok(Self {
            socket,
            dest,
            ttl,
            loopback,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn dest(&self) -> SocketAddr {
        self.dest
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

    pub fn set_ttl(&mut self, ttl: u8) -> io::Result<()> {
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
            set_multicast_interface(&self.socket, dest, None)?;
        }
        Ok(())
    }
}

/// A UDP receiver.  Multicast groups are joined on construction.
#[derive(Debug)]
pub struct UdpReceiver {
    socket: Arc<UdpSocket>,
    pub group: Option<SocketAddr>,
}

impl UdpReceiver {
    /// Bind to `local` and join `group` if it is a multicast address.
    pub fn bind(local: SocketAddr, group: Option<SocketAddr>, iface: Option<&str>) -> Result<Self> {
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
        bind_to_iface(&socket, iface)?;
        set_tos(&socket, default_tos())?;
        let socket: UdpSocket = socket.into();

        if let Some(g) = group {
            join_group(&socket, g, iface)?;
        }
        Ok(Self {
            socket: Arc::new(socket),
            group,
        })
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
        let recv = Self::bind(local, None, iface)?;
        if let Some(g) = group {
            if g.ip().is_multicast() {
                let ssm = match (g, source) {
                    (SocketAddr::V4(a), Some(IpAddr::V4(s))) => {
                        join_ssm(recv.socket(), *a.ip(), s, iface).is_ok()
                    }
                    _ => false,
                };
                if !ssm {
                    join_group(recv.socket(), g, iface)?;
                }
            }
        }
        Ok(Self {
            socket: recv.socket,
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
    let addr = iface.and_then(resolve_iface_addr);
    match dest {
        SocketAddr::V4(_) => {
            let ip = match addr {
                Some(IpAddr::V4(ip)) => ip,
                _ => Ipv4Addr::UNSPECIFIED,
            };
            let mreq = libc::ip_mreqn {
                imr_multiaddr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(
                        dest.ip().to_string().parse::<Ipv4Addr>().unwrap().octets(),
                    ),
                },
                imr_address: libc::in_addr {
                    s_addr: u32::from_ne_bytes(ip.octets()),
                },
                imr_ifindex: 0,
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
            let idx = iface.and_then(iface_index).unwrap_or(0);
            let fd = socket.as_raw_fd();
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    libc::IPPROTO_IPV6,
                    libc::IPV6_MULTICAST_IF,
                    &idx as *const _ as *const libc::c_void,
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
pub fn join_group(socket: &UdpSocket, group: SocketAddr, iface: Option<&str>) -> io::Result<()> {
    match group {
        SocketAddr::V4(a) => {
            let if_addr = iface
                .and_then(resolve_iface_addr)
                .and_then(|ip| match ip {
                    IpAddr::V4(v4) => Some(v4),
                    _ => None,
                })
                .unwrap_or(Ipv4Addr::UNSPECIFIED);
            let rc = socket.join_multicast_v4(a.ip(), &if_addr);
            match rc {
                Ok(()) => Ok(()),
                Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => Ok(()),
                Err(e) => Err(e),
            }
        }
        SocketAddr::V6(a) => {
            let idx = iface.and_then(iface_index).unwrap_or(0);
            let rc = socket.join_multicast_v6(a.ip(), idx);
            match rc {
                Ok(()) => Ok(()),
                Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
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

/// Parse a multicast/unicast destination with a default port.
pub fn parse_dest(spec: &str, default_port: u16) -> Result<SocketAddr> {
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

    #[test]
    fn parse_destinations() {
        assert_eq!(parse_dest("239.1.2.3:5004", 5004).unwrap().port(), 5004);
        assert_eq!(parse_dest("239.1.2.3", 5006).unwrap().port(), 5006);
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
