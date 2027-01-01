use std::{
    collections::{HashMap, VecDeque},
    ffi::CString,
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddrV4},
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    ptr::null_mut,
    sync::Arc,
    time::Duration,
};

use mio::{Events, Interest, Poll, Token, Waker, unix::SourceFd};
use socket2::{Domain, InterfaceIndexOrAddress, Protocol, Socket, Type};

use super::{
    Buffer, Packet, PacketIo, PathId,
    batch::{receive, send},
    memory::MessageMemory,
};
use crate::settings::{Direction, Endpoint};

const WAKER: Token = Token(usize::MAX);
const TIMER: Token = Token(usize::MAX - 1);

/// The kernel uses `net.core.rmem_max` and `net.core.wmem_max` if they are smaller.
const RECEIVE_BUFFER_SIZE: usize = 32 << 20;
const SEND_BUFFER_SIZE: usize = 4 << 20;
const MULTICAST_TTL: u32 = 64;

/// Sockets of the kernel.
pub struct SocketIo {
    poll: Poll,
    events: Events,
    timer: Timer,
    senders: HashMap<PathId, SendSocket>,
    receivers: HashMap<PathId, ReceiveSocket>,
    /// The receivers that can have packets. Each one is in the queue once.
    ready: VecDeque<PathId>,
    memory: MessageMemory,
}

struct SendSocket {
    socket: Socket,
    /// Whether the kernel splits large messages into packets. Not all interfaces and packet sizes allow it.
    can_segment: bool,
}

struct ReceiveSocket {
    socket: Socket,
    source: Option<Ipv4Addr>,
    is_ready: bool,
}

impl SocketIo {
    /// The waker ends a call of `wait` from another thread.
    pub fn new() -> io::Result<(Self, Arc<Waker>)> {
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKER)?);
        let timer = Timer::new()?;
        poll.registry().register(&mut SourceFd(&timer.0.as_raw_fd()), TIMER, Interest::READABLE)?;
        let io = Self {
            poll,
            events: Events::with_capacity(256),
            timer,
            senders: HashMap::new(),
            receivers: HashMap::new(),
            ready: VecDeque::new(),
            memory: MessageMemory::new(),
        };
        Ok((io, waker))
    }

    fn open_sender(&mut self, id: PathId, endpoint: &Endpoint) -> io::Result<()> {
        let socket = new_socket(endpoint)?;
        socket.set_send_buffer_size(SEND_BUFFER_SIZE)?;
        if endpoint.address.ip().is_multicast() {
            socket.set_multicast_ttl_v4(MULTICAST_TTL)?;
            if let Some(index) = interface_index(endpoint)? {
                set_multicast_interface(&socket, index)?;
            }
        }
        socket.connect(&endpoint.address.into())?;
        self.senders.insert(id, SendSocket { socket, can_segment: true });
        Ok(())
    }

    fn open_receiver(&mut self, id: PathId, endpoint: &Endpoint, source: Option<Ipv4Addr>) -> io::Result<()> {
        let socket = new_socket(endpoint)?;
        socket.set_recv_buffer_size(RECEIVE_BUFFER_SIZE)?;
        if let Err(error) = set_option(&socket, libc::SOL_UDP, libc::UDP_GRO, &1_i32) {
            tracing::info!("the kernel does not combine received packets: {error}");
        }
        let group = *endpoint.address.ip();
        if group.is_multicast() {
            // Several streams can use the same port or the same group.
            socket.set_reuse_address(true)?;
            // Otherwise the socket also gets packets of groups that other sockets have joined.
            socket.set_multicast_all_v4(false)?;
        }
        socket.bind(&endpoint.address.into())?;
        if group.is_multicast() {
            join(&socket, endpoint, source)?;
        }
        let token = Token(id.0 as usize);
        self.poll.registry().register(&mut SourceFd(&socket.as_raw_fd()), token, Interest::READABLE)?;
        tracing::debug!("{} has a receive buffer of {} bytes", endpoint.address, socket.recv_buffer_size()?);
        self.receivers.insert(id, ReceiveSocket { socket, source, is_ready: false });
        Ok(())
    }
}

impl PacketIo for SocketIo {
    fn open(&mut self, id: PathId, endpoint: &Endpoint) -> io::Result<()> {
        match endpoint.direction {
            Direction::Send => self.open_sender(id, endpoint),
            Direction::Receive { source } => self.open_receiver(id, endpoint, source),
        }
    }

    fn close(&mut self, id: PathId) {
        self.senders.remove(&id);
        // The kernel removes a closed socket from epoll.
        if self.receivers.remove(&id).is_some() {
            self.ready.retain(|ready| *ready != id);
        }
    }

    fn wait(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        // The timeout of epoll has a resolution of 1 ms.
        let timeout = match timeout {
            Some(timeout) if !timeout.is_zero() => {
                self.timer.start(timeout)?;
                None
            }
            timeout => timeout,
        };
        match self.poll.poll(&mut self.events, timeout) {
            Err(error) if error.kind() == ErrorKind::Interrupted => return Ok(()),
            result => result?,
        }
        for event in &self.events {
            let id = PathId(event.token().0 as u64);
            if let Some(receiver) = self.receivers.get_mut(&id).filter(|receiver| !receiver.is_ready) {
                receiver.is_ready = true;
                self.ready.push_back(id);
            }
        }
        Ok(())
    }

    fn receive(&mut self, received: &mut Vec<(PathId, Buffer)>) -> bool {
        let Some(id) = self.ready.pop_front() else { return false };
        let receiver = self.receivers.get_mut(&id).expect("a closed path is not ready");
        let result = receive(receiver.socket.as_fd(), &mut self.memory, receiver.source, |buffer| {
            received.push((id, buffer));
        });
        // There can be more packets after an error, for example after an ICMP message.
        receiver.is_ready = !matches!(&result, Err(error) if error.kind() == ErrorKind::WouldBlock);
        if receiver.is_ready {
            self.ready.push_back(id);
        }
        !self.ready.is_empty()
    }

    fn send(&mut self, id: PathId, packets: &[Packet]) -> io::Result<usize> {
        let Some(sender) = self.senders.get_mut(&id) else { return Err(ErrorKind::NotConnected.into()) };
        sender.send(packets).or_else(|error| match error.raw_os_error() {
            Some(libc::EAGAIN | libc::ENOBUFS) => Ok(0),
            // The receiver does not exist, which is not an error for a sender.
            Some(libc::ECONNREFUSED) => Ok(packets.len()),
            _ => Err(error),
        })
    }
}

impl SendSocket {
    fn send(&mut self, packets: &[Packet]) -> io::Result<usize> {
        let result = match send(self.socket.as_fd(), packets, self.can_segment) {
            // The answer to an earlier packet.
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                send(self.socket.as_fd(), packets, self.can_segment)
            }
            result => result,
        };
        match result {
            // The error is EMSGSIZE if a packet is larger than the MTU. A single one is then fragmented.
            Err(error)
                if self.can_segment
                    && matches!(error.raw_os_error(), Some(libc::EMSGSIZE | libc::EINVAL | libc::EIO)) =>
            {
                tracing::info!("the kernel does not segment the packets of a path: {error}");
                self.can_segment = false;
                send(self.socket.as_fd(), packets, false)
            }
            result => result,
        }
    }
}

fn new_socket(endpoint: &Endpoint) -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    if !endpoint.interface.is_empty() {
        socket.bind_device(Some(endpoint.interface.as_bytes()))?;
    }
    Ok(socket)
}

fn interface_index(endpoint: &Endpoint) -> io::Result<Option<u32>> {
    if endpoint.interface.is_empty() {
        return Ok(None);
    }
    let name = CString::new(&*endpoint.interface)?;
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        index => Ok(Some(index)),
    }
}

fn set_multicast_interface(socket: &Socket, index: u32) -> io::Result<()> {
    let request = libc::ip_mreqn {
        imr_multiaddr: libc::in_addr { s_addr: 0 },
        imr_address: libc::in_addr { s_addr: 0 },
        imr_ifindex: index as libc::c_int,
    };
    set_option(socket, libc::IPPROTO_IP, libc::IP_MULTICAST_IF, &request)
}

/// The kernel only accepts packets from the source if there is one.
fn join(socket: &Socket, endpoint: &Endpoint, source: Option<Ipv4Addr>) -> io::Result<()> {
    let group = *endpoint.address.ip();
    let index = interface_index(endpoint)?.unwrap_or(0);
    let Some(source) = source else {
        return socket.join_multicast_v4_n(&group, &InterfaceIndexOrAddress::Index(index));
    };
    let mut request: libc::group_source_req = unsafe { std::mem::zeroed() };
    request.gsr_interface = index;
    for (target, address) in [(&mut request.gsr_group, group), (&mut request.gsr_source, source)] {
        let address = socket2::SockAddr::from(SocketAddrV4::new(address, 0));
        unsafe {
            std::ptr::copy_nonoverlapping(
                address.as_ptr().cast::<u8>(),
                std::ptr::from_mut(target).cast(),
                address.len() as usize,
            );
        }
    }
    set_option(socket, libc::IPPROTO_IP, libc::MCAST_JOIN_SOURCE_GROUP, &request)
}

fn set_option<T>(socket: &Socket, level: libc::c_int, name: libc::c_int, value: &T) -> io::Result<()> {
    let value = std::ptr::from_ref(value).cast();
    let status = unsafe { libc::setsockopt(socket.as_raw_fd(), level, name, value, size_of::<T>() as libc::socklen_t) };
    if status < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

struct Timer(OwnedFd);

impl Timer {
    fn new() -> io::Result<Self> {
        let flags = libc::TFD_NONBLOCK | libc::TFD_CLOEXEC;
        let timer = unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, flags) };
        if timer < 0 { Err(io::Error::last_os_error()) } else { Ok(Self(unsafe { OwnedFd::from_raw_fd(timer) })) }
    }

    /// Replaces the time that was set before. The timer does not have to be read, because epoll is edge-triggered.
    fn start(&self, time: Duration) -> io::Result<()> {
        let none = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        let value = libc::itimerspec {
            it_interval: none,
            it_value: libc::timespec { tv_sec: time.as_secs() as _, tv_nsec: time.subsec_nanos().into() },
        };
        let status = unsafe { libc::timerfd_settime(self.0.as_raw_fd(), 0, &value, null_mut()) };
        if status < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use super::*;

    #[test]
    fn sends_single_packets_if_the_kernel_cannot_segment() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, None).unwrap();
        socket.connect(&receiver.local_addr().unwrap().into()).unwrap();
        // The kernel rejects segmentation without checksums.
        set_option(&socket, libc::SOL_SOCKET, libc::SO_NO_CHECK, &1_i32).unwrap();
        let mut sender = SendSocket { socket, can_segment: true };
        let packets = [Packet { head: &[1; 12], data: [2; 100].as_slice().into() }; 3];
        assert_eq!(sender.send(&packets).unwrap(), 3);
        assert!(!sender.can_segment);
        for _ in packets {
            assert_eq!(receiver.recv(&mut [0; 200]).unwrap(), 112);
        }
    }
}
