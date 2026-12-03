//! Route netlink notifications drive snapshots of the current Linux network.
//! If the sandbox blocks route netlink, the app clock periodically samples
//! connectivity. Interfaces without a default route can still reach a LAN.

use std::fs;
use std::io;
use std::mem::{self, size_of_val};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use async_io::Async;
use octara::BuildCx;
use octara::module::ModuleError;

use crate::network::{Feed, NetworkKind, NetworkStatus};

const INTERFACE_PATH: &str = "/sys/class/net";

pub(crate) fn monitor(build: &mut BuildCx<'_>, feed: Feed) {
    build.spawn("network.linux", move |task| async move {
        let mut socket = route_socket().and_then(Async::new_nonblocking).ok();
        loop {
            let status = task.background(current_status).await;
            match feed.publish(status) {
                Ok(()) => {}
                Err(ModuleError::Busy) => {
                    task.sleep_with_slack(Duration::from_millis(100), 7).await;
                    continue;
                }
                Err(_) => break,
            }
            if let Some(route) = &socket
                && route.read_with(receive_change).await.is_ok()
            {
                continue;
            }
            socket = None;
            task.sleep_with_slack(Duration::from_secs(2), 7).await;
        }
    });
}

fn route_socket() -> io::Result<OwnedFd> {
    // SAFETY: These flags open a nonblocking route netlink socket. On success
    // this function takes ownership of the newly allocated descriptor.
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful socket call returned an owned descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: The address is a C struct with integer fields and padding.
    let mut address: libc::sockaddr_nl = unsafe { mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address.nl_groups =
        (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR | libc::RTMGRP_IPV4_ROUTE | libc::RTMGRP_IPV6_ROUTE)
            as u32;
    // SAFETY: The pointer and length describe the initialized netlink address.
    let bound =
        unsafe { libc::bind(fd.as_raw_fd(), (&raw const address).cast::<libc::sockaddr>(), size_of_val(&address) as libc::socklen_t) };
    if bound == 0 { Ok(fd) } else { Err(io::Error::last_os_error()) }
}

fn receive_change(fd: &OwnedFd) -> io::Result<()> {
    let mut received = false;
    let mut byte = 0u8;
    for _ in 0..64 {
        // SAFETY: recv borrows a live nonblocking socket and one writable byte.
        // Netlink is datagram oriented, so the unread payload is discarded.
        let count = unsafe { libc::recv(fd.as_raw_fd(), (&raw mut byte).cast(), 1, 0) };
        if count >= 0 {
            received = true;
            continue;
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock if received => return Ok(()),
            _ if error.raw_os_error() == Some(libc::ENOBUFS) => return Ok(()),
            _ => return Err(error),
        }
    }
    Ok(())
}

fn current_status() -> NetworkStatus {
    let interfaces = Path::new(INTERFACE_PATH);
    let ipv4 = fs::read_to_string("/proc/net/route").unwrap_or_default();
    let ipv6 = fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    let interface = [default_ipv4_route(&ipv4), default_ipv6_route(&ipv6)]
        .into_iter()
        .flatten()
        .map(|name| interfaces.join(name))
        .find(|path| link_is_up(path))
        .or_else(|| {
            let entries = fs::read_dir(interfaces).ok()?;
            entries.flatten().filter(|entry| entry.file_name() != "lo").map(|entry| entry.path()).filter(|path| link_is_up(path)).min()
        });
    let Some(interface) = interface else { return NetworkStatus::default() };
    let kind = interface_kind(&interface);
    NetworkStatus { online: true, kind, expensive: kind == NetworkKind::Cellular, constrained: false }
}

fn default_ipv4_route(routes: &str) -> Option<&str> {
    routes
        .lines()
        .skip(1)
        .filter_map(|row| {
            let mut fields = row.split_whitespace();
            let interface = fields.next()?;
            let destination = fields.next()?;
            let flags = fields.nth(1)?;
            let metric = fields.nth(2)?.parse::<u32>().ok()?;
            let mask = fields.next()?;
            (destination == "00000000" && mask == "00000000" && route_is_up(flags)).then_some((metric, interface))
        })
        .min()
        .map(|(_, interface)| interface)
}

fn default_ipv6_route(routes: &str) -> Option<&str> {
    routes
        .lines()
        .filter_map(|row| {
            let mut fields = row.split_whitespace();
            let destination = fields.next()?;
            let prefix = fields.next()?;
            let metric = u32::from_str_radix(fields.nth(3)?, 16).ok()?;
            let flags = fields.nth(2)?;
            let interface = fields.next()?;
            (destination == "00000000000000000000000000000000" && prefix == "00" && interface != "lo" && route_is_up(flags))
                .then_some((metric, interface))
        })
        .min()
        .map(|(_, interface)| interface)
}

fn route_is_up(flags: &str) -> bool {
    u32::from_str_radix(flags, 16).is_ok_and(|flags| flags & u32::from(libc::RTF_UP | libc::RTF_REJECT) == u32::from(libc::RTF_UP))
}

fn link_is_up(path: &Path) -> bool {
    fs::read_to_string(path.join("operstate")).is_ok_and(|state| matches!(state.trim(), "up" | "unknown"))
}

fn interface_kind(path: &Path) -> NetworkKind {
    let uevent = fs::read_to_string(path.join("uevent")).unwrap_or_default();
    if uevent.lines().any(|line| line == "DEVTYPE=wlan") || path.join("phy80211").exists() || path.join("wireless").exists() {
        NetworkKind::Wifi
    } else if uevent.lines().any(|line| line == "DEVTYPE=wwan")
        || path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"wwan"))
    {
        NetworkKind::Cellular
    } else if fs::read_to_string(path.join("type")).is_ok_and(|kind| kind.trim() == "1") {
        NetworkKind::Ethernet
    } else {
        NetworkKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_routes_skip_host_entries_and_rejected_paths() {
        let ipv4 = "Iface Destination Gateway Flags RefCnt Use Metric Mask\n\
                    wlan0 00000000 01010101 0003 0 0 600 00000000\n\
                    eth0 00000000 01010101 0003 0 0 100 00000000\n\
                    rejected 00000000 01010101 0203 0 0 10 00000000\n\
                    private 00000000 01010101 0003 0 0 1 000000FF";
        assert_eq!(default_ipv4_route(ipv4), Some("eth0"));
        let ipv6 = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo\n\
                    00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000100 00000001 00000000 00000003 wlan0";
        assert_eq!(default_ipv6_route(ipv6), Some("wlan0"));
    }
}
