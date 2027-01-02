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

/// Extracts a 6-byte link-layer MAC address from a raw BSD/macOS `sockaddr_dl` buffer.
///
/// Keeps `addr` as a raw byte pointer and uses `offset_of!` + `read_unaligned` instead of
/// constructing `&libc::sockaddr_dl`, because `sockaddr_dl` is variable-length (`sdl_nlen +
/// sdl_alen` commonly exceeds the fixed `sdl_data: [c_char; 12]` field on macOS interfaces such
/// as `bridge0`, `vmenet0`, and `bridge100`) and `sockaddr` only guarantees 1-byte alignment.
///
/// # Safety
/// `addr` must be readable for at least `offset_of!(libc::sockaddr_dl, sdl_len) + 1` bytes, and
/// once `sdl_len` is read from that header byte, `addr` must be readable for `sdl_len` bytes.
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios"
))]
unsafe fn read_sockaddr_dl_mac(addr: *const u8) -> Option<[u8; 6]> {
    let len_off = std::mem::offset_of!(libc::sockaddr_dl, sdl_len);
    let nlen_off = std::mem::offset_of!(libc::sockaddr_dl, sdl_nlen);
    let alen_off = std::mem::offset_of!(libc::sockaddr_dl, sdl_alen);
    let data_off = std::mem::offset_of!(libc::sockaddr_dl, sdl_data);
    let header_end = data_off.max(nlen_off + 1).max(alen_off + 1);

    // SAFETY: Caller guarantees `sdl_len` is readable.
    let sdl_len = usize::from(unsafe { std::ptr::read_unaligned(addr.add(len_off)) });
    if sdl_len < header_end {
        return None;
    }

    // SAFETY: `sdl_len >= header_end` guarantees `sdl_nlen` and `sdl_alen` lie within `addr`.
    let nlen = usize::from(unsafe { std::ptr::read_unaligned(addr.add(nlen_off)) });
    let alen = unsafe { std::ptr::read_unaligned(addr.add(alen_off)) };
    if alen != 6 {
        return None;
    }

    let mac_off = data_off.checked_add(nlen)?;
    let mac_end = mac_off.checked_add(6)?;
    if mac_end > sdl_len {
        return None;
    }

    // SAFETY: `mac_off..mac_end` lies within `0..sdl_len`, which the caller guarantees is readable.
    Some(unsafe { std::ptr::read_unaligned(addr.add(mac_off).cast::<[u8; 6]>()) })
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
            let addr_ptr = ifa.ifa_addr.cast::<u8>();
            // SAFETY: `ifa_addr` is non-null and starts with `sockaddr`'s header (`sa_len`/`sa_family`).
            let family = unsafe {
                std::ptr::read_unaligned(
                    addr_ptr
                        .add(std::mem::offset_of!(libc::sockaddr, sa_family))
                        .cast::<libc::sa_family_t>(),
                )
            } as i32;
            if family == libc::AF_LINK {
                // SAFETY: `AF_LINK` addresses are `sockaddr_dl` buffers whose total length is
                // encoded in `sdl_len`.
                if let Some(mac_bytes) = unsafe { read_sockaddr_dl_mac(addr_ptr) } {
                    let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                        .to_string_lossy()
                        .into_owned();
                    result.insert(name, format_mac_6(&mac_bytes));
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
            // SAFETY: `ifa_addr` is non-null and starts with `sockaddr::sa_family`.
            let family = unsafe {
                std::ptr::read_unaligned(
                    ifa.ifa_addr
                        .cast::<u8>()
                        .add(std::mem::offset_of!(libc::sockaddr, sa_family))
                        .cast::<libc::sa_family_t>(),
                )
            } as i32;
            if family == libc::AF_PACKET {
                // SAFETY: `AF_PACKET` addresses are `sockaddr_ll` structs; `read_unaligned` avoids
                // assuming stricter alignment (`sockaddr_ll` is 4-byte aligned, `sockaddr` is 2).
                let sll =
                    unsafe { std::ptr::read_unaligned(ifa.ifa_addr.cast::<libc::sockaddr_ll>()) };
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

#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "ios"
    )
))]
mod tests {
    use super::*;

    fn build_sockaddr_dl(name: &[u8], mac: &[u8], sdl_len_override: Option<u8>) -> Vec<u8> {
        let data_off = std::mem::offset_of!(libc::sockaddr_dl, sdl_data);
        let total = data_off + name.len() + mac.len();
        let mut buf = vec![0u8; total.max(data_off)];
        buf[std::mem::offset_of!(libc::sockaddr_dl, sdl_len)] =
            sdl_len_override.unwrap_or(total as u8);
        buf[std::mem::offset_of!(libc::sockaddr_dl, sdl_family)] = libc::AF_LINK as u8;
        buf[std::mem::offset_of!(libc::sockaddr_dl, sdl_nlen)] = name.len() as u8;
        buf[std::mem::offset_of!(libc::sockaddr_dl, sdl_alen)] = mac.len() as u8;
        buf[data_off..data_off + name.len()].copy_from_slice(name);
        buf[data_off + name.len()..data_off + name.len() + mac.len()].copy_from_slice(mac);
        buf
    }

    #[test]
    fn read_sockaddr_dl_mac_handles_long_names_beyond_fixed_sdl_data() {
        let mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        // `bridge100` (9 bytes) + 6-byte MAC = 15 bytes > 12-byte fixed `sdl_data` array on macOS.
        let buf = build_sockaddr_dl(b"bridge100", &mac, None);
        // Offset by 1 byte inside an outer buffer to also exercise unaligned pointer reads.
        let mut unaligned = Vec::with_capacity(buf.len() + 1);
        unaligned.push(0xFF);
        unaligned.extend_from_slice(&buf);
        // SAFETY: `unaligned[1..]` holds a complete `sockaddr_dl` whose `sdl_len == buf.len()`.
        let parsed = unsafe { read_sockaddr_dl_mac(unaligned.as_ptr().add(1)) };
        assert_eq!(parsed, Some(mac));
    }

    #[test]
    fn read_sockaddr_dl_mac_rejects_truncated_and_non_6_byte_entries() {
        let mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let full = build_sockaddr_dl(b"bridge100", &mac, None);
        let truncated_len = (full.len() - 1) as u8;
        let truncated = build_sockaddr_dl(b"bridge100", &mac, Some(truncated_len));
        // SAFETY: `truncated` has at least `truncated_len` readable bytes.
        assert_eq!(unsafe { read_sockaddr_dl_mac(truncated.as_ptr()) }, None);

        // Short header (`sdl_len` smaller than `offset_of!(sockaddr_dl, sdl_data)`).
        let short_hdr = [2u8, libc::AF_LINK as u8];
        // SAFETY: `short_hdr` has `sdl_len == 2` readable bytes.
        assert_eq!(unsafe { read_sockaddr_dl_mac(short_hdr.as_ptr()) }, None);

        // Non-6-byte link address (e.g. loopback with `sdl_alen == 0`).
        let no_mac = build_sockaddr_dl(b"lo0", &[], None);
        // SAFETY: `no_mac` has `sdl_len` readable bytes.
        assert_eq!(unsafe { read_sockaddr_dl_mac(no_mac.as_ptr()) }, None);
    }

    #[test]
    fn interface_mac_addresses_runs_cleanly_on_host() {
        let macs = interface_mac_addresses();
        for mac in macs.values() {
            assert_eq!(mac.len(), 17);
        }
    }
}
