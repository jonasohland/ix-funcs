//! `recvmmsg(2)` and `sendmmsg(2)`, with `UDP_GRO` and `UDP_SEGMENT` from `udp(7)`.

use std::{
    io,
    mem::{offset_of, zeroed},
    net::Ipv4Addr,
    os::fd::{AsRawFd, BorrowedFd},
    ptr::null_mut,
};

use super::{BATCH_SIZE, Buffer, Packet, memory::MessageMemory};

/// The maximum number of messages in one call of `receive`. Each can have several packets.
pub const MESSAGE_COUNT: usize = 16;

const EMPTY: libc::iovec = libc::iovec { iov_base: null_mut(), iov_len: 0 };
/// The interface sends the packets of a message without a pause. A receiver with a slower interface lost packets when
/// messages had several packets of 8960 bytes, so these are sent in separate messages.
const MAX_MESSAGE_SIZE: usize = 16 << 10;

/// The control message `UDP_SEGMENT`. The kernel splits the message into packets of this size.
#[repr(C)]
#[derive(Clone, Copy)]
struct Segmentation {
    header: libc::cmsghdr,
    size: u16,
}

impl Segmentation {
    fn new(size: usize) -> Self {
        let mut header: libc::cmsghdr = unsafe { zeroed() };
        header.cmsg_len = Self::LEN as _;
        header.cmsg_level = libc::SOL_UDP;
        header.cmsg_type = libc::UDP_SEGMENT;
        Self { header, size: size as u16 }
    }

    const LEN: usize = offset_of!(Self, size) + size_of::<u16>();
}

/// The control message `UDP_GRO`, with the size of the packets that the kernel has combined.
#[repr(C)]
#[derive(Clone, Copy)]
struct Combination {
    header: libc::cmsghdr,
    size: libc::c_int,
}

/// Adds the received packets to `received`. If `source` is set, packets from other addresses are empty.
pub fn receive(
    socket: BorrowedFd,
    memory: &mut MessageMemory,
    source: Option<Ipv4Addr>,
    mut received: impl FnMut(Buffer),
) -> io::Result<()> {
    let mut parts = [EMPTY; MESSAGE_COUNT];
    let mut addresses: [libc::sockaddr_in; MESSAGE_COUNT] = unsafe { zeroed() };
    let mut combinations: [Combination; MESSAGE_COUNT] = unsafe { zeroed() };
    let mut messages: [libc::mmsghdr; MESSAGE_COUNT] = unsafe { zeroed() };
    for (index, memory) in memory.prepare().enumerate() {
        parts[index] = libc::iovec { iov_base: memory.as_mut_ptr().cast(), iov_len: memory.len() };
        let header = &mut messages[index].msg_hdr;
        header.msg_iov = &mut parts[index];
        header.msg_iovlen = 1;
        header.msg_name = (&raw mut addresses[index]).cast();
        header.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        header.msg_control = (&raw mut combinations[index]).cast();
        header.msg_controllen = size_of::<Combination>() as _;
    }
    let (count, flags) = (MESSAGE_COUNT as libc::c_uint, libc::MSG_DONTWAIT);
    let result = unsafe { libc::recvmmsg(socket.as_raw_fd(), messages.as_mut_ptr(), count, flags as _, null_mut()) };
    let count = usize::try_from(result).map_err(|_| io::Error::last_os_error())?;
    for (index, message) in messages[..count].iter().enumerate() {
        let is_complete = message.msg_hdr.msg_flags & libc::MSG_TRUNC == 0;
        let sender = Ipv4Addr::from(u32::from_be(addresses[index].sin_addr.s_addr));
        let is_accepted = is_complete && source.is_none_or(|source| source == sender);
        let size = if is_accepted { message.msg_len as usize } else { 0 };
        let Combination { header, size: packet_size } = combinations[index];
        // The kernel does not write the control message if there is only one packet.
        let is_combined = (header.cmsg_level, header.cmsg_type) == (libc::SOL_UDP, libc::UDP_GRO);
        let packet_size = if is_combined { packet_size as usize } else { size }.max(1);
        // A packet without data is also returned.
        for start in (0..size.max(1)).step_by(packet_size) {
            received(Buffer { memory: memory.get(index).clone(), range: start..size.min(start + packet_size) });
        }
    }
    Ok(())
}

/// Returns the number of packets that were sent. With `can_segment`, one message has several packets.
pub fn send(socket: BorrowedFd, packets: &[Packet], can_segment: bool) -> io::Result<usize> {
    let packets = &packets[..packets.len().min(BATCH_SIZE)];
    let mut parts = [[EMPTY; 2]; BATCH_SIZE];
    for (parts, packet) in parts.iter_mut().zip(packets) {
        *parts = [packet.head.into(), packet.data]
            .map(|data| libc::iovec { iov_base: data.as_ptr().cast_mut().cast(), iov_len: data.len() });
    }
    let mut messages: [libc::mmsghdr; BATCH_SIZE] = unsafe { zeroed() };
    let mut segmentations = [Segmentation::new(0); BATCH_SIZE];
    // The number of packets up to the end of each message.
    let mut ends = [0; BATCH_SIZE];
    let (mut count, mut start) = (0, 0);
    while start < packets.len() {
        let end = start + if can_segment { segment_count(&packets[start..]) } else { 1 };
        let header = &mut messages[count].msg_hdr;
        let parts = parts[start..end].as_flattened_mut();
        header.msg_iov = parts.as_mut_ptr();
        header.msg_iovlen = parts.len() as _;
        if end - start > 1 {
            segmentations[count] = Segmentation::new(packets[start].size());
            header.msg_control = (&raw mut segmentations[count]).cast();
            header.msg_controllen = Segmentation::LEN as _;
        }
        ends[count] = end;
        count += 1;
        start = end;
    }
    let flags = libc::MSG_DONTWAIT;
    let sent = unsafe { libc::sendmmsg(socket.as_raw_fd(), messages.as_mut_ptr(), count as libc::c_uint, flags as _) };
    let sent = usize::try_from(sent).map_err(|_| io::Error::last_os_error())?;
    Ok(if sent == 0 { 0 } else { ends[sent - 1] })
}

/// The number of packets from the first one that can be in one message. All have the same size, and only the last one
/// can be smaller.
fn segment_count(packets: &[Packet]) -> usize {
    let size = packets[0].size();
    let max_count = (MAX_MESSAGE_SIZE / size.max(1)).clamp(1, packets.len());
    let count = packets[..max_count].iter().take_while(|packet| packet.size() == size).count();
    let has_smaller = packets[..max_count].get(count).is_some_and(|packet| (1..size).contains(&packet.size()));
    count + usize::from(has_smaller)
}

#[cfg(test)]
mod tests {
    use std::{net::UdpSocket, os::fd::AsFd};

    use super::*;

    fn content(packet: &Packet) -> Vec<u8> {
        [packet.head, packet.data.copy_start(&mut [0; 10_000])].concat()
    }

    fn packets<'a>(data: &'a [u8], sizes: &[usize]) -> Vec<Packet<'a>> {
        let mut start = 0;
        let mut packet = |size: &usize| {
            let content = &data[start..start + size];
            start += size;
            let (head, data) = content.split_at(size / 3);
            Packet { head, data: data.into() }
        };
        sizes.iter().map(&mut packet).collect()
    }

    #[test]
    fn only_the_last_packet_of_a_message_can_be_smaller() {
        let data = vec![0; 600_000];
        let count = |sizes: &[usize]| segment_count(&packets(&data, sizes));
        assert_eq!(count(&[1460]), 1);
        assert_eq!(count(&[1460, 1460, 1460]), 3);
        assert_eq!(count(&[1460, 1460, 900, 900]), 3);
        assert_eq!(count(&[1460, 900, 1460]), 2);
        assert_eq!(count(&[900, 1460, 1460]), 1);
        assert_eq!(count(&[1460, 0, 1460]), 1);
        assert_eq!(count(&[1460; 64]), 11);
        assert_eq!(count(&[8960; 64]), 1);
        assert_eq!(count(&[0, 1460]), 1);
    }

    #[test]
    fn splits_combined_packets() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let enabled = 1_i32;
        let status = unsafe {
            let size = size_of::<i32>() as libc::socklen_t;
            libc::setsockopt(receiver.as_raw_fd(), libc::SOL_UDP, libc::UDP_GRO, (&raw const enabled).cast(), size)
        };
        assert_eq!(status, 0);
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.connect(receiver.local_addr().unwrap()).unwrap();
        let data: Vec<u8> = (0..60_000_u32).map(|index| (index * 7 % 251) as u8).collect();
        let packets = packets(&data, &[1500, 1460, 1460, 1460, 700, 0, 8960]);
        let mut memory = MessageMemory::new();
        let mut held = Vec::new();
        for _ in 0..20 {
            assert_eq!(send(sender.as_fd(), &packets, true).unwrap(), packets.len());
            let mut received = Vec::new();
            receive(receiver.as_fd(), &mut memory, None, |buffer| received.push(buffer)).unwrap();
            let contents: Vec<_> = received.iter().map(AsRef::as_ref).collect();
            let expected: Vec<_> = packets.iter().map(content).collect();
            assert_eq!(contents, expected);
            assert!(std::ptr::eq(received[2].memory.as_ptr(), received[4].memory.as_ptr()), "not combined");
            // The memory must not be used again while there is a packet.
            held.push((received.remove(3), expected[3].clone()));
        }
        assert!(held.iter().all(|(buffer, expected)| buffer.as_ref() == expected));
        let other = Some(Ipv4Addr::new(127, 0, 0, 2));
        send(sender.as_fd(), &packets, true).unwrap();
        receive(receiver.as_fd(), &mut memory, other, |buffer| assert!(buffer.as_ref().is_empty())).unwrap();
    }

    #[test]
    fn segmentation_does_not_change_the_packets() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.connect(receiver.local_addr().unwrap()).unwrap();
        let data: Vec<u8> = (0..60_000_u32).map(|index| (index * 7 % 251) as u8).collect();
        let sizes = [1500, 1460, 1460, 1460, 700, 1460, 1460, 8000, 8000, 8960, 8960, 12];
        let packets = packets(&data, &sizes);
        for can_segment in [false, true] {
            assert_eq!(send(sender.as_fd(), &packets, can_segment).unwrap(), packets.len());
            let mut buffer = [0; 10_000];
            for packet in &packets {
                let size = receiver.recv(&mut buffer).unwrap();
                assert_eq!(buffer[..size], content(packet), "{can_segment}");
            }
        }
    }
}
