//! 本机端口监听探测：直接查系统 TCP/UDP 表（iphlpapi），不启动 netstat 进程。

use std::collections::HashSet;

/// 正在监听的端口（按协议分别查：tcp 看监听表，udp 看 UDP 端点表）。
#[cfg(windows)]
pub fn listening_ports(udp: bool) -> Option<HashSet<u16>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, GetExtendedUdpTable};

    const AF_INET: u32 = 2;
    const TCP_TABLE_BASIC_LISTENER: i32 = 2;
    const UDP_TABLE_BASIC: i32 = 1;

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
