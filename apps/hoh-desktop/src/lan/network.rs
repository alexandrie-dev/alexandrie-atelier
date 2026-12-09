use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    ffi::CStr,
    io,
    net::{Ipv4Addr, SocketAddrV4},
    num::NonZeroU32,
    ptr,
};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Interface {
    pub name: String,
    pub address: Ipv4Addr,
    pub prefix: u32,
    #[serde(skip)]
    index: NonZeroU32,
}

impl Interface {
    pub(super) fn from_address(
        name: String,
        address: Ipv4Addr,
        netmask: Ipv4Addr,
        index: NonZeroU32,
    ) -> Option<Self> {
        let mask = u32::from(netmask);
        let prefix = mask.leading_ones();
        if !address.is_private() || !(8..=30).contains(&prefix) || mask != u32::MAX << (32 - prefix)
        {
            return None;
        }
        let host = u32::from(address) & !mask;
        if host == 0 || host == !mask {
            return None;
        }
        Some(Self {
            name,
            address,
            prefix,
            index,
        })
    }

    pub fn admits(&self, peer: Ipv4Addr) -> bool {
        let mask = u32::MAX << (32 - self.prefix);
        let host = u32::from(peer) & !mask;
        peer.is_private()
            && peer != self.address
            && u32::from(peer) & mask == u32::from(self.address) & mask
            && host != 0
            && host != !mask
    }

    pub fn active(&self) -> bool {
        interfaces().is_ok_and(|interfaces| interfaces.contains(self))
    }

    fn socket(&self) -> io::Result<Socket> {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        #[cfg(target_os = "linux")]
        socket.bind_device(Some(self.name.as_bytes()))?;
        #[cfg(target_os = "macos")]
        socket.bind_device_by_index_v4(Some(self.index))?;
        // SAFETY: this option reads a c_int from the borrowed pointer and uses this live socket.
        use std::os::fd::AsRawFd;
        let enabled: libc::c_int = 1;
        if unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_DONTROUTE,
                (&raw const enabled).cast(),
                std::mem::size_of_val(&enabled) as libc::socklen_t,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        socket.set_nonblocking(true)?;
        Ok(socket)
    }

    pub fn listen(&self, port: u16) -> io::Result<TcpListener> {
        let socket = self.socket()?;
        socket.set_reuse_address(true)?;
        socket.bind(&SocketAddrV4::new(self.address, port).into())?;
        socket.listen(16)?;
        TcpListener::from_std(socket.into())
    }

    pub async fn connect(&self, address: SocketAddrV4) -> io::Result<TcpStream> {
        if !self.admits(*address.ip()) || !self.active() {
            return Err(io::Error::other("The host is outside the local network."));
        }
        let socket = self.socket()?;
        socket.bind(&SocketAddrV4::new(self.address, 0).into())?;
        TcpSocket::from_std_stream(socket.into())
            .connect(address.into())
            .await
    }
}

struct IfAddrs(*mut libc::ifaddrs);

impl Drop for IfAddrs {
    fn drop(&mut self) {
        // SAFETY: this is the list returned by getifaddrs, and this guard owns it.
        unsafe { libc::freeifaddrs(self.0) };
    }
}

pub fn interfaces() -> io::Result<Vec<Interface>> {
    let mut list = ptr::null_mut();
    // SAFETY: list is an initialized out pointer. The successful list is guarded below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let list = IfAddrs(list);
    let mut next = list.0;
    let mut interfaces = Vec::new();
    while !next.is_null() {
        // SAFETY: the list and its address/name pointers remain valid until the guard is dropped.
        let entry = unsafe { &*next };
        next = entry.ifa_next;
        let required = (libc::IFF_UP | libc::IFF_RUNNING | libc::IFF_BROADCAST) as u32;
        let rejected = (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) as u32;
        if entry.ifa_flags & required != required
            || entry.ifa_flags & rejected != 0
            || entry.ifa_addr.is_null()
            || entry.ifa_netmask.is_null()
            || entry.ifa_name.is_null()
        {
            continue;
        }
        // SAFETY: getifaddrs provides valid socket address pointers for this entry.
        let (address, mask, name, index) = unsafe {
            if (*entry.ifa_addr).sa_family as i32 != libc::AF_INET
                || !matches!(
                    (*entry.ifa_netmask).sa_family as i32,
                    libc::AF_INET | libc::AF_UNSPEC
                )
            {
                continue;
            }
            let address = (*entry.ifa_addr.cast::<libc::sockaddr_in>())
                .sin_addr
                .s_addr;
            let mask = (*entry.ifa_netmask.cast::<libc::sockaddr_in>())
                .sin_addr
                .s_addr;
            let Ok(name) = CStr::from_ptr(entry.ifa_name).to_str() else {
                continue;
            };
            if !lan_adapter(name) {
                continue;
            }
            let Some(index) = NonZeroU32::new(libc::if_nametoindex(entry.ifa_name)) else {
                continue;
            };
            (
                Ipv4Addr::from(address.to_ne_bytes()),
                Ipv4Addr::from(mask.to_ne_bytes()),
                name,
                index,
            )
        };
        if let Some(interface) = Interface::from_address(name.into(), address, mask, index) {
            interfaces.push(interface);
        }
    }
    interfaces.sort_by(|left, right| (&left.name, left.address).cmp(&(&right.name, right.address)));
    interfaces.dedup();
    Ok(interfaces)
}

#[cfg(target_os = "linux")]
fn lan_adapter(name: &str) -> bool {
    let path = std::path::Path::new("/sys/class/net").join(name);
    // A hardware adapter has a device link and ARPHRD_ETHER. This excludes bridges and VPNs.
    path.join("device").is_symlink()
        && std::fs::read_to_string(path.join("type")).is_ok_and(|kind| kind.trim() == "1")
}

#[cfg(target_os = "macos")]
fn lan_adapter(name: &str) -> bool {
    // macOS exposes Ethernet and Wi-Fi adapters as enN.
    name.strip_prefix("en").is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub fn route(address: Ipv4Addr) -> Result<Interface, String> {
    let mut candidates: Vec<_> = interfaces()
        .map_err(|_| "Could not read the local network interfaces.")?
        .into_iter()
        .filter(|interface| interface.admits(address))
        .collect();
    candidates.sort_by_key(|interface| std::cmp::Reverse(interface.prefix));
    if let [first, second, ..] = &candidates[..]
        && first.prefix == second.prefix
    {
        return Err("More than one local network matches the host address.".into());
    }
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| "The host IP must be on the same local Wi-Fi or Ethernet subnet.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_boundary_uses_interface_mask_and_excludes_non_hosts() {
        let interface = Interface::from_address(
            "test".into(),
            "192.168.10.1".parse().unwrap(),
            "255.255.254.0".parse().unwrap(),
            NonZeroU32::MIN,
        )
        .unwrap();
        assert!(interface.admits("192.168.11.3".parse().unwrap()));
        for rejected in [
            "192.168.10.0",
            "192.168.10.1",
            "192.168.11.255",
            "192.168.12.2",
            "100.64.10.2",
            "127.0.0.1",
            "8.8.8.8",
        ] {
            assert!(!interface.admits(rejected.parse().unwrap()), "{rejected}");
        }
        assert!(
            Interface::from_address(
                "test".into(),
                "192.168.10.1".parse().unwrap(),
                "255.0.255.0".parse().unwrap(),
                NonZeroU32::MIN
            )
            .is_none()
        );
    }
}
