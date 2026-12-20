//! OS network adapter enumeration (Win32 `GetAdaptersAddresses`) and POSIX link-layer MAC lookup.

use std::collections::HashMap;
#[cfg(windows)]
use std::net::Ipv4Addr;

#[cfg(windows)]
const WIN_IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

/// Raw metadata and non-loopback IPv4 addresses for one active Windows network adapter.
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsAdapterRaw {
    pub friendly_name: String,
    pub description: String,
    pub if_type: u32,
    pub mac: Option<String>,
    pub ipv4_addresses: Vec<(Ipv4Addr, u8)>,
}

/// Enumerates active (`IfOperStatusUp`) non-loopback Windows adapters and their IPv4 addresses via
/// Win32 `GetAdaptersAddresses`.
#[cfg(windows)]
pub fn enumerate_windows_up_ipv4_adapters() -> Vec<WindowsAdapterRaw> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let mut result = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    let mut succeeded = false;
    for _ in 0..3 {
        let words = (size as usize).div_ceil(std::mem::size_of::<u64>());
        buffer.resize(words, 0);
        // SAFETY: `buffer` is 8-byte aligned and holds at least `size` bytes.
        let status = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if status == NO_ERROR {
            succeeded = true;
            break;
        }
        if status != ERROR_BUFFER_OVERFLOW {
            tracing::warn!(status, "GetAdaptersAddresses failed");
            return result;
        }
    }
    if !succeeded || size == 0 || buffer.is_empty() {
        return result;
    }

    let mut cur = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !cur.is_null() {
        // SAFETY: `cur` points into `buffer` populated by `GetAdaptersAddresses`.
        let adapter = unsafe { &*cur };
        if adapter.OperStatus == IfOperStatusUp
            && adapter.IfType != WIN_IF_TYPE_SOFTWARE_LOOPBACK
            && !adapter.FriendlyName.is_null()
        {
            // SAFETY: `FriendlyName` is a NUL-terminated UTF-16 string populated by Windows.
            let friendly_name = unsafe { read_wide_cstr(adapter.FriendlyName) };
            let description = if adapter.Description.is_null() {
                String::new()
            } else {
                // SAFETY: `Description` is a NUL-terminated UTF-16 string populated by Windows.
                unsafe { read_wide_cstr(adapter.Description) }
            };
            let mac = (adapter.PhysicalAddressLength == 6)
                .then(|| format_mac_6(&adapter.PhysicalAddress[..6]));

            let mut ipv4_addresses = Vec::new();
            let mut unicast_ptr = adapter.FirstUnicastAddress;
            while !unicast_ptr.is_null() {
                // SAFETY: `unicast_ptr` is a valid node in the adapter's unicast address list.
                let unicast = unsafe { &*unicast_ptr };
                if !unicast.Address.lpSockaddr.is_null() {
                    // SAFETY: `lpSockaddr` is valid for at least `SOCKADDR`.
                    let family = unsafe { (*unicast.Address.lpSockaddr).sa_family };
                    if family == AF_INET {
                        // SAFETY: `sa_family == AF_INET` guarantees a `SOCKADDR_IN` layout;
                        // `read_unaligned` avoids assuming stricter alignment than `SOCKADDR`.
                        let sin = unsafe {
                            std::ptr::read_unaligned(
                                unicast.Address.lpSockaddr.cast::<SOCKADDR_IN>(),
                            )
                        };
                        // SAFETY: Accessing the byte-octet view of `IN_ADDR` is always valid.
                        let octets = unsafe { sin.sin_addr.S_un.S_un_b };
                        let ip = Ipv4Addr::new(octets.s_b1, octets.s_b2, octets.s_b3, octets.s_b4);
                        if !ip.is_loopback() {
                            ipv4_addresses.push((ip, unicast.OnLinkPrefixLength));
                        }
                    }
                }
                unicast_ptr = unicast.Next;
            }
            if !ipv4_addresses.is_empty() {
                result.push(WindowsAdapterRaw {
                    friendly_name,
                    description,
                    if_type: adapter.IfType,
                    mac,
                    ipv4_addresses,
                });
            }
        }
        cur = adapter.Next;
    }

    result
}

#[cfg(windows)]
unsafe fn read_wide_cstr(ptr: *const u16) -> String {
    let mut len = 0usize;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let wide = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(wide)
}

#[cfg(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios"
))]
fn format_mac_6(bytes: &[u8]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

/// Returns a map from OS interface name to lowercased colon-delimited 6-byte MAC address.
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios"
))]
pub fn interface_mac_addresses() -> HashMap<String, String> {
    use std::ffi::CStr;

    let mut result = HashMap::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initializes `addrs` on success and we always pair it with `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return result;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node in the linked list returned by `getifaddrs`.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
            // SAFETY: `ifa_addr` is non-null and valid for at least `sockaddr`.
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            if family == libc::AF_LINK {
                // SAFETY: `AF_LINK` addresses are `sockaddr_dl` structs.
                let sdl = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_dl) };
                if sdl.sdl_alen == 6 {
                    let nlen = usize::from(sdl.sdl_nlen);
                    // SAFETY: `sdl_data` contains `sdl_nlen` bytes of name followed by `sdl_alen`
                    // bytes of link-layer address in the kernel-allocated `ifaddrs` buffer.
                    let mac_ptr = unsafe { (sdl.sdl_data.as_ptr() as *const u8).add(nlen) };
                    let mac_bytes = unsafe { std::slice::from_raw_parts(mac_ptr, 6) };
                    let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                        .to_string_lossy()
                        .into_owned();
                    result.insert(name, format_mac_6(mac_bytes));
                }
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: `addrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(addrs) };
    result
}

/// Returns a map from OS interface name to lowercased colon-delimited 6-byte MAC address.
#[cfg(target_os = "linux")]
pub fn interface_mac_addresses() -> HashMap<String, String> {
    use std::ffi::CStr;

    let mut result = HashMap::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initializes `addrs` on success and we always pair it with `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return result;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node in the linked list returned by `getifaddrs`.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
            // SAFETY: `ifa_addr` is non-null and valid for at least `sockaddr`.
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            if family == libc::AF_PACKET {
                // SAFETY: `AF_PACKET` addresses are `sockaddr_ll` structs.
                let sll = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_ll) };
                if sll.sll_halen == 6 {
                    let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                        .to_string_lossy()
                        .into_owned();
                    result.insert(name, format_mac_6(&sll.sll_addr[..6]));
                }
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: `addrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(addrs) };
    result
}

/// Returns an empty map on platforms where MAC lookup is not needed via `getifaddrs`.
#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios"
)))]
pub fn interface_mac_addresses() -> HashMap<String, String> {
    HashMap::new()
}
