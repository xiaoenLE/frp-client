//! 通过 Windows IP Helper 检查到服务器的路由和本机监听端口。

use std::collections::HashSet;
use std::net::SocketAddr;

/// 只查询本机路由表及出口网卡，不发探测包，也不要求局域网能访问公网。
pub fn has_route(target: SocketAddr) -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetBestInterfaceEx, GetIfEntry2, MIB_IF_ROW2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_INET};

    // SOCKADDR_INET 的两个成员都以地址族开头，按实际地址族填充。
    unsafe {
        let mut addr: SOCKADDR_INET = std::mem::zeroed();
        match target {
            SocketAddr::V4(v4) => {
                addr.Ipv4.sin_family = AF_INET;
                addr.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.ip().octets());
            }
            SocketAddr::V6(v6) => {
                addr.Ipv6.sin6_family = AF_INET6;
                addr.Ipv6.sin6_addr.u.Byte = v6.ip().octets();
                addr.Ipv6.Anonymous.sin6_scope_id = v6.scope_id();
            }
        }
        let mut iface: MIB_IF_ROW2 = std::mem::zeroed();
        GetBestInterfaceEx(std::ptr::addr_of!(addr).cast(), &mut iface.InterfaceIndex) == 0
            && GetIfEntry2(&mut iface) == 0
            && iface.OperStatus == IfOperStatusUp
    }
}

/// 正在监听的端口（按协议分别查：tcp 看监听表，udp 看 UDP 端点表）。
#[cfg(windows)]
pub fn listening_ports(udp: bool) -> Option<HashSet<u16>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, TCP_TABLE_BASIC_LISTENER, UDP_TABLE_BASIC,
    };

    const AF_INET: u32 = 2;

    let mut set = HashSet::new();
    unsafe {
        let mut size: u32 = 0;
        let first = if udp {
            GetExtendedUdpTable(std::ptr::null_mut(), &mut size, 0, AF_INET, UDP_TABLE_BASIC, 0)
        } else {
            GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, AF_INET, TCP_TABLE_BASIC_LISTENER, 0)
        };
        // 122 = ERROR_INSUFFICIENT_BUFFER
        if first != 122 || size == 0 {
            return None;
        }
        let mut buf: Vec<u32> = vec![0; ((size as usize) + 3) / 4 + 4];
        let rc = if udp {
            GetExtendedUdpTable(buf.as_mut_ptr() as *mut _, &mut size, 0, AF_INET, UDP_TABLE_BASIC, 0)
        } else {
            GetExtendedTcpTable(buf.as_mut_ptr() as *mut _, &mut size, 0, AF_INET, TCP_TABLE_BASIC_LISTENER, 0)
        };
        if rc != 0 {
            return None;
        }
        let count = buf[0] as usize;
        // MIB_TCPROW: dwState, dwLocalAddr, dwLocalPort, dwRemoteAddr, dwRemotePort（5 × u32）
        // MIB_UDPROW: dwLocalAddr, dwLocalPort（2 × u32）
        let (stride, port_idx) = if udp { (2usize, 1usize) } else { (5usize, 2usize) };
        let words = &buf[1..];
        for i in 0..count {
            let base = i * stride;
            if base + stride > words.len() {
                break;
            }
            let raw = words[base + port_idx] as u16;
            let port = u16::from_be(raw);
            if port != 0 {
                set.insert(port);
            }
        }
    }
    Some(set)
}

#[cfg(not(windows))]
pub fn listening_ports(_udp: bool) -> Option<HashSet<u16>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn reports_listeners_and_udp_endpoints_only() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let tcp_ports = listening_ports(false).unwrap();
        assert!(tcp_ports.contains(&listener.local_addr().unwrap().port()));
        assert!(!tcp_ports.contains(&client.local_addr().unwrap().port()));
        assert!(listening_ports(true).unwrap().contains(&udp.local_addr().unwrap().port()));
    }
}
