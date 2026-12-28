#![allow(unsafe_code)]

use std::{
    collections::{HashSet, VecDeque},
    ffi::{CStr, c_char, c_int, c_void},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::{AsRawFd, BorrowedFd},
    ptr::NonNull,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use portwyn_core::guest_network::{
    BlockReason, DestinationClass, FrameVerdict, GuestNetworkPolicy, NAT_GUEST, filter_guest_frame,
};

use super::net::{MAX_PACKET_SIZE, SocketBackend};

#[repr(C)]
struct PortwynSlirp {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn portwyn_slirp_new(
        send_packet: Option<unsafe extern "C" fn(*const u8, usize, *mut c_void) -> isize>,
        opaque: *mut c_void,
    ) -> *mut PortwynSlirp;
    fn portwyn_slirp_free(slirp: *mut PortwynSlirp);
    fn portwyn_slirp_input(slirp: *mut PortwynSlirp, packet: *const u8, length: usize) -> c_int;
    fn portwyn_slirp_wait(slirp: *mut PortwynSlirp, wake_fd: c_int, limit_ms: u32) -> c_int;
    fn portwyn_slirp_dispatch(slirp: *mut PortwynSlirp);
    fn portwyn_slirp_version() -> *const c_char;
    fn portwyn_slirp_forward_ssh(slirp: *mut PortwynSlirp, port: u16) -> c_int;
}

struct CallbackState {
    incoming: VecDeque<Vec<u8>>,
}

/// How long a snapshot of the Mac's interface addresses is trusted. A newly
/// assigned address (network change, VPN) is treated as Internet until the
/// next refresh.
const HOST_ADDRESS_REFRESH: Duration = Duration::from_secs(2);
/// Distinct blocked destinations logged before only the totals are.
const MAX_LOGGED_BLOCKS: usize = 32;

#[derive(Default)]
struct HostAddresses {
    addresses: Vec<IpAddr>,
    refreshed: Option<Instant>,
}

impl HostAddresses {
    fn refresh_if_stale(&mut self) {
        if self
            .refreshed
            .is_some_and(|refreshed| refreshed.elapsed() < HOST_ADDRESS_REFRESH)
        {
            return;
        }
        self.addresses = interface_addresses();
        self.refreshed = Some(Instant::now());
    }
}

/// The addresses currently assigned to the Mac's interfaces. On failure the
/// list is empty: private and loopback ranges are still blocked by class.
fn interface_addresses() -> Vec<IpAddr> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&raw mut list) } != 0 {
        return Vec::new();
    }
    let mut addresses = Vec::new();
    let mut entry = list;
    while let Some(interface) = unsafe { entry.as_ref() } {
        if let Some(address) = unsafe { interface.ifa_addr.as_ref() } {
            match i32::from(address.sa_family) {
                libc::AF_INET => {
                    let address = unsafe { &*interface.ifa_addr.cast::<libc::sockaddr_in>() };
                    addresses.push(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                        address.sin_addr.s_addr,
                    ))));
                }
                libc::AF_INET6 => {
                    let address = unsafe { &*interface.ifa_addr.cast::<libc::sockaddr_in6>() };
                    addresses.push(IpAddr::V6(Ipv6Addr::from(address.sin6_addr.s6_addr)));
                }
                _ => {}
            }
        }
        entry = interface.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    addresses
}

/// Blocked guest traffic is logged once per distinct reason, so a game that
/// scans the network cannot flood the VM log.
#[derive(Default)]
struct BlockedTraffic {
    logged: HashSet<BlockReason>,
    total: u64,
}

impl BlockedTraffic {
    fn record(&mut self, reason: BlockReason, policy: GuestNetworkPolicy) {
        self.total += 1;
        if self.logged.len() < MAX_LOGGED_BLOCKS && self.logged.insert(reason) {
            let hint = match reason {
                BlockReason::Destination(_, DestinationClass::LocalNetwork)
                    if !policy.local_network =>
                {
                    " (local network access is off)"
                }
                _ => "",
            };
            eprintln!(
                "Guest network blocked {}{hint}; {} blocked so far",
                describe(reason),
                self.total
            );
        } else if self.total.is_power_of_two() {
            eprintln!("Guest network has blocked {} frames", self.total);
        }
    }
}

fn describe(reason: BlockReason) -> String {
    match reason {
        BlockReason::Destination(address, class) => format!("{} {address}", class.label()),
        BlockReason::NatService(address) => format!("unsupported NAT service on {address}"),
        BlockReason::EtherType(ethertype) => format!("Ethernet type {ethertype:#06x}"),
        BlockReason::Malformed => "a malformed frame".to_owned(),
    }
}

pub(super) struct SlirpNetworkBackend {
    slirp: NonNull<PortwynSlirp>,
    callbacks: Box<CallbackState>,
    policy: GuestNetworkPolicy,
    host_addresses: HostAddresses,
    blocked: BlockedTraffic,
    /// Rejected or oversized frames and failed socket polls. None may end
    /// the session: drop the frame or retry next tick.
    input_errors: u64,
    poll_errors: u64,
}

/// Log the first few occurrences, then every power of two.
fn worth_logging(count: u64) -> bool {
    count <= 3 || count.is_power_of_two()
}

impl SlirpNetworkBackend {
    pub(super) fn new(ssh_port: Option<u16>, local_network: bool) -> Result<Self> {
        let mut callbacks = Box::new(CallbackState {
            incoming: VecDeque::new(),
        });
        let opaque = (&raw mut *callbacks).cast::<c_void>();
        let slirp = unsafe { portwyn_slirp_new(Some(send_packet), opaque) };
        let slirp = NonNull::new(slirp).context("libslirp could not create a NAT stack")?;

        let version = unsafe { portwyn_slirp_version() };
        if !version.is_null() {
            let version = unsafe { CStr::from_ptr(version) }.to_string_lossy();
            eprintln!(
                "libslirp NAT enabled: version={version}, guest={NAT_GUEST}/24, local network {}",
                if local_network { "allowed" } else { "blocked" }
            );
        }

        let backend = Self {
            slirp,
            callbacks,
            policy: GuestNetworkPolicy {
                local_network,
                ssh_forward: ssh_port.is_some(),
            },
            host_addresses: HostAddresses::default(),
            blocked: BlockedTraffic::default(),
            input_errors: 0,
            poll_errors: 0,
        };
        if let Some(port) = ssh_port {
            let status = unsafe { portwyn_slirp_forward_ssh(backend.slirp.as_ptr(), port) };
            if status != 0 {
                return Err(std::io::Error::from_raw_os_error(status)).with_context(|| {
                    format!("cannot forward SSH on 127.0.0.1:{port}; close the other listener and restart Linux")
                });
            }
            eprintln!("SSH forwarding: 127.0.0.1:{port} -> {NAT_GUEST}:22 (TCP)");
        }
        Ok(backend)
    }

    fn drain_packets(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) {
        while let Some(frame) = self.callbacks.incoming.pop_front() {
            if frame.len() > MAX_PACKET_SIZE {
                self.input_errors += 1;
                if worth_logging(self.input_errors) {
                    eprintln!(
                        "virtio-net dropped an oversized {}-byte frame from libslirp",
                        frame.len()
                    );
                }
                continue;
            }
            pending_rx.push_back(frame);
        }
    }
}

impl SocketBackend for SlirpNetworkBackend {
    fn transmit(&mut self, frame: &[u8], pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        // Guest-to-host destination policy; see portwyn_core::guest_network.
        self.host_addresses.refresh_if_stale();
        let host = &self.host_addresses.addresses;
        if let FrameVerdict::Block(reason) =
            filter_guest_frame(frame, self.policy, |address| host.contains(&address))
        {
            self.blocked.record(reason, self.policy);
            self.drain_packets(pending_rx);
            return Ok(());
        }
        let status =
            unsafe { portwyn_slirp_input(self.slirp.as_ptr(), frame.as_ptr(), frame.len()) };
        if status != 0 {
            self.input_errors += 1;
            if worth_logging(self.input_errors) {
                eprintln!(
                    "virtio-net dropped a guest frame libslirp rejected (errno {status}; {} so far)",
                    self.input_errors
                );
            }
        }
        self.drain_packets(pending_rx);
        Ok(())
    }

    fn wait(&mut self, wake: BorrowedFd<'_>, limit: Duration) {
        let limit = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: `slirp` is live until drop.
        let status = unsafe { portwyn_slirp_wait(self.slirp.as_ptr(), wake.as_raw_fd(), limit) };
        if status != 0 {
            // EAGAIN/ENOMEM under memory pressure; try again shortly.
            self.poll_errors += 1;
            if worth_logging(self.poll_errors) {
                eprintln!(
                    "virtio-net socket poll failed: {} ({} so far); retrying",
                    std::io::Error::from_raw_os_error(status),
                    self.poll_errors
                );
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn dispatch(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        // SAFETY: `slirp` is live until drop.
        unsafe { portwyn_slirp_dispatch(self.slirp.as_ptr()) };
        self.drain_packets(pending_rx);
        Ok(())
    }
}

impl Drop for SlirpNetworkBackend {
    fn drop(&mut self) {
        unsafe {
            portwyn_slirp_free(self.slirp.as_ptr());
        }
    }
}

unsafe extern "C" fn send_packet(data: *const u8, length: usize, opaque: *mut c_void) -> isize {
    if data.is_null() || opaque.is_null() || length > MAX_PACKET_SIZE {
        return -1;
    }
    let state = unsafe { &mut *opaque.cast::<CallbackState>() };
    let bytes = unsafe { std::slice::from_raw_parts(data, length) };
    state.incoming.push_back(bytes.to_vec());
    isize::try_from(length).unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{Ipv4Addr, TcpListener},
        os::fd::AsFd,
    };

    fn sum(bytes: &[u8]) -> u32 {
        bytes
            .chunks(2)
            .map(|pair| {
                u32::from(u16::from_be_bytes([
                    pair[0],
                    pair.get(1).copied().unwrap_or(0),
                ]))
            })
            .sum()
    }

    fn fold(mut sum: u32) -> [u8; 2] {
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        (!u16::try_from(sum).unwrap()).to_be_bytes()
    }

    /// Just enough TCP to stand in for the guest's SSH server.
    struct Peer {
        backend: SlirpNetworkBackend,
        wake: std::os::unix::net::UnixStream,
        port: [u8; 2],
        sent: u32,
        window: u32,
        received: u32,
        flags: u8,
        reading: bool,
    }

    impl Peer {
        const FIN: u8 = 1;
        const SYN: u8 = 2;
        const RST: u8 = 4;
        const ACK: u8 = 16;

        fn send(&mut self, flags: u8, payload: usize) {
            let mut frame = vec![0x52, 0x55, 10, 0, 2, 2, 2, 0, 0, 0, 0, 1, 8, 0];
            let mut ip = vec![0x45, 0];
            ip.extend(u16::try_from(40 + payload).unwrap().to_be_bytes());
            ip.extend([0, 0, 0, 0, 64, 6, 0, 0, 10, 0, 2, 15, 10, 0, 2, 2]);
            let check = fold(sum(&ip));
            ip[10..12].copy_from_slice(&check);
            let mut tcp = vec![0, 22, self.port[0], self.port[1]];
            tcp.extend(self.sent.to_be_bytes());
            tcp.extend(self.received.to_be_bytes());
            // A 1000-byte window that never moves fills libslirp's buffers.
            tcp.extend([0x50, flags, 3, 0xe8, 0, 0, 0, 0]);
            tcp.resize(20 + payload, 0);
            let length = u32::try_from(tcp.len()).unwrap();
            let check = fold(sum(&ip[12..20]) + 6 + length + sum(&tcp));
            tcp[16..18].copy_from_slice(&check);
            frame.extend(ip);
            frame.extend(tcp);
            self.sent += u32::try_from(payload).unwrap() + u32::from(flags & Self::SYN != 0);
            let mut replies = VecDeque::new();
            self.backend.transmit(&frame, &mut replies).unwrap();
            self.observe(replies);
        }

        fn poll(&mut self) {
            let mut replies = VecDeque::new();
            self.backend
                .wait(self.wake.as_fd(), Duration::from_millis(1));
            self.backend.dispatch(&mut replies).unwrap();
            self.observe(replies);
        }

        fn observe(&mut self, replies: VecDeque<Vec<u8>>) {
            for frame in replies {
                if frame.len() < 54 || frame[12..14] != [8, 0] || frame[23] != 6 {
                    continue;
                }
                let tcp = &frame[34..];
                let data = usize::from(u16::from_be_bytes([frame[16], frame[17]]))
                    - 20
                    - usize::from(tcp[12] >> 4) * 4;
                let word = |at: usize| u32::from_be_bytes(tcp[at..at + 4].try_into().unwrap());
                self.flags |= tcp[13];
                if tcp[13] & Self::SYN != 0 {
                    self.port = [tcp[0], tcp[1]];
                    self.received = word(4) + 1;
                }
                if self.reading && word(4) == self.received {
                    self.received += u32::try_from(data).unwrap();
                }
                if tcp[13] & Self::ACK != 0 {
                    self.window = u32::from(u16::from_be_bytes([tcp[14], tcp[15]]));
                }
            }
        }
    }

    #[test]
    fn a_peer_reset_with_full_buffers_does_not_abort() {
        use std::io::Write as _;
        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let mut peer = Peer {
            backend: SlirpNetworkBackend::new(Some(port), false).unwrap(),
            wake: std::os::unix::net::UnixStream::pair().unwrap().0,
            port: [0; 2],
            sent: 1000,
            window: 0,
            received: 0,
            flags: 0,
            reading: false,
        };
        // Announce the guest's address.
        let mut arp = vec![0xff; 6];
        arp.extend([2, 0, 0, 0, 0, 1, 8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
        arp.extend([
            2, 0, 0, 0, 0, 1, 10, 0, 2, 15, 0, 0, 0, 0, 0, 0, 10, 0, 2, 2,
        ]);
        arp.resize(60, 0);
        peer.backend.transmit(&arp, &mut VecDeque::new()).unwrap();

        let mut client = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        for _ in 0..200 {
            if peer.flags & Peer::SYN != 0 {
                break;
            }
            peer.poll();
        }
        assert_ne!(
            peer.flags & Peer::SYN,
            0,
            "libslirp never opened the connection"
        );
        peer.send(Peer::SYN | Peer::ACK, 0);
        peer.poll();

        // The host sends more than the guest's window and libslirp's buffer.
        client.set_nonblocking(true).unwrap();
        for _ in 0..100 {
            let _ = client.write(&vec![0; 65_536]);
            peer.poll();
        }
        // The guest sends until the client's buffer and libslirp's are full.
        for _ in 0..20_000 {
            if peer.window < 1000 {
                break;
            }
            peer.send(Peer::ACK, 1000);
            peer.poll();
        }
        assert!(peer.window < 1000, "the send buffer never filled");

        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: The option value outlives the call.
        unsafe {
            libc::setsockopt(
                client.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&raw const linger).cast(),
                u32::try_from(size_of::<libc::linger>()).unwrap(),
            );
        }
        drop(client);
        for _ in 0..200 {
            peer.poll();
        }
        // The guest still gets the data libslirp holds, then the end.
        peer.reading = true;
        for _ in 0..10_000 {
            if peer.flags & (Peer::FIN | Peer::RST) != 0 {
                return;
            }
            peer.send(Peer::ACK, 0);
            peer.poll();
        }
        panic!("the guest never saw the connection end");
    }

    #[test]
    fn ssh_is_loopback_only_and_busy_port_is_an_error() {
        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        assert!(SlirpNetworkBackend::new(Some(port), false).is_err());
        drop(reservation);
        let backend = SlirpNetworkBackend::new(Some(port), false).unwrap();
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
        // An INADDR_ANY listener would also occupy the Mac's other addresses.
        let route = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        route.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).unwrap();
        let address = route.local_addr().unwrap().ip();
        if !address.is_loopback() && !address.is_unspecified() {
            let other = TcpListener::bind((address, port)).unwrap();
            drop(other);
            assert!(
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::new(address, port),
                    std::time::Duration::from_millis(200)
                )
                .is_err()
            );
        }
        drop(backend);
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }
}
