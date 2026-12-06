use fp_core::network::{
    Adapter, MAX_ADAPTER_NAME_BYTES, MAX_ADAPTERS, MAX_ADDRESSES_PER_ADAPTER, NavigationPhase,
    NetworkChangeAction, NetworkChangeDebounce, NetworkSnapshot,
};
use std::fmt;
use std::mem::size_of;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Instant;
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_ALL_INTERFACES, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    IP_ADAPTER_UNICAST_ADDRESS_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
};

const INITIAL_BUFFER_BYTES: usize = 15 * 1024;
const MAX_BUFFER_BYTES: usize = 1024 * 1024;
const MAX_ATTEMPTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkError {
    System(u32),
    Bounds,
    Malformed,
    ChangedDuringRead,
}

impl fmt::Display for NetworkError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System(code) => write!(formatter, "Windows adapter inventory failed ({code})"),
            Self::Bounds => formatter.write_str("Windows adapter inventory exceeded its bounds"),
            Self::Malformed => formatter.write_str("Windows adapter inventory was malformed"),
            Self::ChangedDuringRead => {
                formatter.write_str("Windows adapter inventory kept changing")
            }
        }
    }
}

impl std::error::Error for NetworkError {}

struct NativeBuffer(Vec<u64>);

impl NativeBuffer {
    fn new(bytes: usize) -> Result<Self, NetworkError> {
        if !(size_of::<IP_ADAPTER_ADDRESSES_LH>()..=MAX_BUFFER_BYTES).contains(&bytes) {
            return Err(NetworkError::Bounds);
        }
        Ok(Self(vec![0; bytes.div_ceil(size_of::<u64>())]))
    }

    fn len(&self) -> usize {
        self.0.len() * size_of::<u64>()
    }

    fn pointer(&mut self) -> *mut IP_ADAPTER_ADDRESSES_LH {
        self.0.as_mut_ptr().cast()
    }

    fn contains<T>(&self, pointer: *const T, bytes: usize) -> Result<(), NetworkError> {
        let offset = (pointer as usize)
            .checked_sub(self.0.as_ptr() as usize)
            .ok_or(NetworkError::Malformed)?;
        if offset.checked_add(bytes).is_none_or(|end| end > self.len()) {
            return Err(NetworkError::Malformed);
        }
        Ok(())
    }

    unsafe fn read<T: Copy>(&self, pointer: *const T) -> Result<T, NetworkError> {
        self.contains(pointer, size_of::<T>())?;
        Ok(unsafe { pointer.read_unaligned() })
    }

    fn string(&self, pointer: *const u16) -> Result<String, NetworkError> {
        let mut units = Vec::new();
        for index in 0..=MAX_ADAPTER_NAME_BYTES {
            let at = (pointer as usize)
                .checked_add(index * size_of::<u16>())
                .ok_or(NetworkError::Malformed)? as *const u16;
            let unit = unsafe { self.read(at)? };
            if unit == 0 {
                let value = String::from_utf16(&units).map_err(|_| NetworkError::Malformed)?;
                return (value.len() <= MAX_ADAPTER_NAME_BYTES)
                    .then_some(value)
                    .ok_or(NetworkError::Bounds);
            }
            units.push(unit);
        }
        Err(NetworkError::Bounds)
    }

    fn socket_address(&self, socket: SOCKET_ADDRESS) -> Result<String, NetworkError> {
        let length =
            usize::try_from(socket.iSockaddrLength).map_err(|_| NetworkError::Malformed)?;
        self.contains(socket.lpSockaddr, length)?;
        if length < size_of::<SOCKADDR>() {
            return Err(NetworkError::Malformed);
        }
        let family = unsafe { self.read(socket.lpSockaddr.cast::<u16>())? };
        match family {
            AF_INET if length >= size_of::<SOCKADDR_IN>() => {
                let address = unsafe { self.read(socket.lpSockaddr.cast::<SOCKADDR_IN>())? };
                let octets = unsafe { address.sin_addr.S_un.S_un_b };
                Ok(Ipv4Addr::new(octets.s_b1, octets.s_b2, octets.s_b3, octets.s_b4).to_string())
            }
            AF_INET6 if length >= size_of::<SOCKADDR_IN6>() => {
                let address = unsafe { self.read(socket.lpSockaddr.cast::<SOCKADDR_IN6>())? };
                let ip = Ipv6Addr::from(unsafe { address.sin6_addr.u.Byte });
                let scope = unsafe { address.Anonymous.sin6_scope_id };
                Ok(if scope == 0 {
                    ip.to_string()
                } else {
                    format!("{ip}%{scope}")
                })
            }
            _ => Err(NetworkError::Malformed),
        }
    }

    fn adapters(&self) -> Result<Vec<Adapter>, NetworkError> {
        self.adapters_mode(false)
    }

    fn adapters_mode(&self, description: bool) -> Result<Vec<Adapter>, NetworkError> {
        let mut pointer = self.0.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut visited = Vec::new();
        let mut adapters = Vec::new();
        while !pointer.is_null() {
            if visited.len() >= MAX_ADAPTERS {
                return Err(NetworkError::Bounds);
            }
            if visited.contains(&pointer) {
                return Err(NetworkError::Malformed);
            }
            visited.push(pointer);
            let adapter = unsafe { self.read(pointer)? };
            let length = unsafe { adapter.Anonymous1.Anonymous.Length } as usize;
            if length < size_of::<IP_ADAPTER_ADDRESSES_LH>() {
                return Err(NetworkError::Malformed);
            }
            self.contains(pointer, length)?;
            let mut address = adapter.FirstUnicastAddress;
            let mut addresses = Vec::new();
            let mut visited_addresses = Vec::new();
            while !address.is_null() {
                if addresses.len() >= MAX_ADDRESSES_PER_ADAPTER {
                    return Err(NetworkError::Bounds);
                }
                if visited_addresses.contains(&address) {
                    return Err(NetworkError::Malformed);
                }
                visited_addresses.push(address);
                let unicast = unsafe { self.read(address)? };
                let length = unsafe { unicast.Anonymous.Anonymous.Length } as usize;
                if length < size_of::<IP_ADAPTER_UNICAST_ADDRESS_LH>() {
                    return Err(NetworkError::Malformed);
                }
                self.contains(address, length)?;
                addresses.push(self.socket_address(unicast.Address)?);
                address = unicast.Next;
            }
            adapters.push(Adapter {
                name: if description {
                    format!(
                        "{} {}",
                        self.string(adapter.FriendlyName)?,
                        self.string(adapter.Description)?
                    )
                } else {
                    self.string(adapter.FriendlyName)?
                },
                up: adapter.OperStatus == IfOperStatusUp,
                addresses,
            });
            pointer = adapter.Next;
        }
        Ok(adapters)
    }
}

pub fn read_adapters() -> Result<Vec<Adapter>, NetworkError> {
    read_adapters_mode(false)
}

fn read_adapters_mode(description: bool) -> Result<Vec<Adapter>, NetworkError> {
    read_adapters_query(
        |buffer, size| unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                GAA_FLAG_INCLUDE_ALL_INTERFACES
                    | GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                buffer,
                size,
            )
        },
        description,
    )
}

#[cfg(test)]
fn read_adapters_with(
    query: impl FnMut(*mut IP_ADAPTER_ADDRESSES_LH, &mut u32) -> u32,
) -> Result<Vec<Adapter>, NetworkError> {
    read_adapters_query(query, false)
}

fn read_adapters_query(
    mut query: impl FnMut(*mut IP_ADAPTER_ADDRESSES_LH, &mut u32) -> u32,
    description: bool,
) -> Result<Vec<Adapter>, NetworkError> {
    let mut requested = INITIAL_BUFFER_BYTES;
    for _ in 0..MAX_ATTEMPTS {
        let mut buffer = NativeBuffer::new(requested)?;
        let mut size = buffer.len() as u32;
        let status = query(buffer.pointer(), &mut size);
        match status {
            ERROR_SUCCESS => {
                return if description {
                    buffer.adapters_mode(true)
                } else {
                    buffer.adapters()
                };
            }
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_BUFFER_OVERFLOW => {
                if size as usize <= buffer.len() {
                    return Err(NetworkError::Malformed);
                }
                requested = size as usize;
            }
            code => return Err(NetworkError::System(code)),
        }
    }
    Err(NetworkError::ChangedDuringRead)
}

#[derive(Default)]
pub struct NetworkMonitor {
    debounce: NetworkChangeDebounce,
}

impl NetworkMonitor {
    pub fn sample(&mut self) -> Result<(), NetworkError> {
        let snapshot =
            NetworkSnapshot::from_adapters(&read_adapters()?).map_err(|_| NetworkError::Bounds)?;
        self.debounce.note(snapshot, Instant::now());
        Ok(())
    }

    pub fn poll(&mut self, phase: NavigationPhase) -> NetworkChangeAction {
        if self.debounce.poll(Instant::now()) {
            NetworkChangeAction::decide(phase)
        } else {
            NetworkChangeAction::None
        }
    }
}

pub fn vpn_connected() -> Result<bool, NetworkError> {
    Ok(read_adapters_mode(true)?.iter().any(cisco_connected))
}

fn cisco_connected(adapter: &Adapter) -> bool {
    let name = adapter.name.to_ascii_lowercase();
    adapter.up
        && ["cisco", "anyconnect", "secure client"]
            .iter()
            .any(|word| name.contains(word))
        && [
            "virtual",
            "miniport",
            "vpn",
            "secure mobility",
            "tunnel",
            "anyconnect",
            "secure client",
        ]
        .iter()
        .any(|word| name.contains(word))
        && adapter.addresses.iter().any(|address| {
            address.parse::<Ipv4Addr>().is_ok_and(|address| {
                !address.is_loopback() && !address.is_link_local() && !address.is_unspecified()
            })
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn cisco_connection_requires_brand_virtual_adapter_and_real_ipv4() {
        use super::*;
        let valid = Adapter {
            name: "Cisco AnyConnect Virtual Miniport".into(),
            up: true,
            addresses: vec!["10.0.0.2".into()],
        };
        assert!(cisco_connected(&valid));
        for name in ["Cisco Ethernet", "WireGuard Tunnel", "Wi-Fi"] {
            assert!(!cisco_connected(&Adapter {
                name: name.into(),
                ..valid.clone()
            }));
        }
        for address in ["169.254.1.2", "127.0.0.1", "::1", "fe80::1", "0.0.0.0"] {
            assert!(!cisco_connected(&Adapter {
                addresses: vec![address.into()],
                ..valid.clone()
            }));
        }
        assert!(!cisco_connected(&Adapter { up: false, ..valid }));
    }
    use super::*;
    use windows_sys::Win32::Networking::WinSock::{
        IN_ADDR, IN_ADDR_0, IN_ADDR_0_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6_0,
    };

    fn at<T>(buffer: &mut NativeBuffer, offset: usize) -> *mut T {
        assert!(offset + size_of::<T>() <= buffer.len());
        (buffer.0.as_mut_ptr() as usize + offset) as *mut T
    }

    fn fixture() -> NativeBuffer {
        let mut buffer = NativeBuffer::new(INITIAL_BUFFER_BYTES).unwrap();
        let name = at::<u16>(&mut buffer, 1024);
        let address = at::<IP_ADAPTER_UNICAST_ADDRESS_LH>(&mut buffer, 2048);
        let socket = at::<SOCKADDR_IN>(&mut buffer, 4096);
        let mut adapter = IP_ADAPTER_ADDRESSES_LH {
            FriendlyName: name,
            FirstUnicastAddress: address,
            OperStatus: IfOperStatusUp,
            ..Default::default()
        };
        adapter.Anonymous1.Anonymous.Length = size_of::<IP_ADAPTER_ADDRESSES_LH>() as u32;
        let mut unicast = IP_ADAPTER_UNICAST_ADDRESS_LH {
            Address: SOCKET_ADDRESS {
                lpSockaddr: socket.cast(),
                iSockaddrLength: size_of::<SOCKADDR_IN>() as i32,
            },
            ..Default::default()
        };
        unicast.Anonymous.Anonymous.Length = size_of::<IP_ADAPTER_UNICAST_ADDRESS_LH>() as u32;
        let sock = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_un_b: IN_ADDR_0_0 {
                        s_b1: 10,
                        s_b2: 0,
                        s_b3: 0,
                        s_b4: 2,
                    },
                },
            },
            ..Default::default()
        };
        unsafe {
            buffer.pointer().write_unaligned(adapter);
            address.write_unaligned(unicast);
            socket.write_unaligned(sock);
            for (index, unit) in "Wi-Fi\0".encode_utf16().enumerate() {
                name.add(index).write_unaligned(unit);
            }
        }
        buffer
    }

    #[test]
    fn real_windows_adapter_inventory_builds_a_bounded_snapshot_without_network_io() {
        let adapters = read_adapters().unwrap();
        assert!(adapters.len() <= MAX_ADAPTERS);
        NetworkSnapshot::from_adapters(&adapters).unwrap();
        let mut monitor = NetworkMonitor::default();
        monitor.sample().unwrap();
        assert_eq!(
            monitor.poll(NavigationPhase::Failed),
            NetworkChangeAction::None
        );
    }

    #[test]
    fn native_buffer_decodes_ipv4_and_scoped_ipv6_without_unaligned_references() {
        let mut buffer = fixture();
        assert_eq!(
            buffer.adapters().unwrap(),
            vec![Adapter {
                name: "Wi-Fi".into(),
                up: true,
                addresses: vec!["10.0.0.2".into()]
            }]
        );
        let socket = at::<SOCKADDR_IN6>(&mut buffer, 4096);
        let address = at::<IP_ADAPTER_UNICAST_ADDRESS_LH>(&mut buffer, 2048);
        let v6 = SOCKADDR_IN6 {
            sin6_family: AF_INET6,
            sin6_addr: IN6_ADDR {
                u: IN6_ADDR_0 {
                    Byte: "fe80::1".parse::<Ipv6Addr>().unwrap().octets(),
                },
            },
            Anonymous: SOCKADDR_IN6_0 { sin6_scope_id: 12 },
            ..Default::default()
        };
        unsafe {
            socket.write_unaligned(v6);
            (*address).Address.iSockaddrLength = size_of::<SOCKADDR_IN6>() as i32;
        }
        assert_eq!(buffer.adapters().unwrap()[0].addresses, ["fe80::1%12"]);
    }

    #[test]
    fn malformed_lists_pointers_lengths_and_strings_fail_without_partial_snapshot() {
        let mut buffer = fixture();
        unsafe { (*buffer.pointer()).Next = buffer.pointer() };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
        let mut buffer = fixture();
        unsafe { (*buffer.pointer()).FriendlyName = std::ptr::dangling_mut::<u16>() };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
        let mut buffer = fixture();
        unsafe { (*buffer.pointer()).Anonymous1.Anonymous.Length = 8 };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
        let mut buffer = fixture();
        let address = at::<IP_ADAPTER_UNICAST_ADDRESS_LH>(&mut buffer, 2048);
        unsafe { (*address).Next = address };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
        let mut buffer = fixture();
        let address = at::<IP_ADAPTER_UNICAST_ADDRESS_LH>(&mut buffer, 2048);
        unsafe { (*address).Address.iSockaddrLength = -1 };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
        let mut buffer = fixture();
        let name = at::<u16>(&mut buffer, 1024);
        unsafe { name.write_unaligned(0xd800) };
        assert_eq!(buffer.adapters(), Err(NetworkError::Malformed));
    }

    #[test]
    fn inventory_hotplug_retries_are_bounded_and_errors_never_become_empty_success() {
        let mut attempts = 0;
        let result = read_adapters_with(|_, size| {
            attempts += 1;
            if attempts == 1 {
                *size = 2 * INITIAL_BUFFER_BYTES as u32;
                ERROR_BUFFER_OVERFLOW
            } else {
                ERROR_NO_DATA
            }
        });
        assert_eq!(result.unwrap(), Vec::new());
        assert_eq!(attempts, 2);
        let mut attempts = 0;
        assert_eq!(
            read_adapters_with(|_, size| {
                attempts += 1;
                *size *= 2;
                ERROR_BUFFER_OVERFLOW
            }),
            Err(NetworkError::ChangedDuringRead)
        );
        assert_eq!(attempts, MAX_ATTEMPTS);
        assert_eq!(
            read_adapters_with(|_, size| {
                *size = MAX_BUFFER_BYTES as u32 + 1;
                ERROR_BUFFER_OVERFLOW
            }),
            Err(NetworkError::Bounds)
        );
        assert_eq!(
            read_adapters_with(|_, _| ERROR_BUFFER_OVERFLOW),
            Err(NetworkError::Malformed)
        );
        assert_eq!(read_adapters_with(|_, _| 5), Err(NetworkError::System(5)));
    }
}
