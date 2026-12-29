//! `recvmmsg(2)` and `sendmmsg(2)`.

use std::{
    io,
    mem::zeroed,
    net::Ipv4Addr,
    os::fd::{AsRawFd, BorrowedFd},
    ptr::null_mut,
};

use super::{BATCH_SIZE, Buffer, Packet};

const EMPTY: libc::iovec = libc::iovec { iov_base: null_mut(), iov_len: 0 };

/// Fills the first buffers and returns their number. If `source` is set, packets from other addresses are empty.
pub fn receive(socket: BorrowedFd, buffers: &mut [Buffer], source: Option<Ipv4Addr>) -> io::Result<usize> {
    let count = buffers.len().min(BATCH_SIZE);
    let mut parts = [EMPTY; BATCH_SIZE];
    let mut addresses: [libc::sockaddr_in; BATCH_SIZE] = unsafe { zeroed() };
    let mut messages: [libc::mmsghdr; BATCH_SIZE] = unsafe { zeroed() };
    for index in 0..count {
        let memory = &mut buffers[index].memory;
        parts[index] = libc::iovec { iov_base: memory.as_mut_ptr().cast(), iov_len: memory.len() };
        let header = &mut messages[index].msg_hdr;
        header.msg_iov = &mut parts[index];
        header.msg_iovlen = 1;
        header.msg_name = (&raw mut addresses[index]).cast();
        header.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
    }
    let flags = libc::MSG_DONTWAIT;
    let received = unsafe {
        libc::recvmmsg(socket.as_raw_fd(), messages.as_mut_ptr(), count as libc::c_uint, flags as _, null_mut())
    };
    let received = usize::try_from(received).map_err(|_| io::Error::last_os_error())?;
    for ((buffer, message), address) in buffers.iter_mut().zip(&messages[..received]).zip(&addresses) {
        let is_complete = message.msg_hdr.msg_flags & libc::MSG_TRUNC == 0;
        let sender = Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr));
        let is_accepted = is_complete && source.is_none_or(|source| source == sender);
        buffer.size = if is_accepted { message.msg_len as usize } else { 0 };
    }
    Ok(received)
}

/// Returns the number of packets that were sent.
pub fn send(socket: BorrowedFd, packets: &[Packet]) -> io::Result<usize> {
    let count = packets.len().min(BATCH_SIZE);
    let mut parts = [[EMPTY; 2]; BATCH_SIZE];
    let mut messages: [libc::mmsghdr; BATCH_SIZE] = unsafe { zeroed() };
    for index in 0..count {
        let part = |data: &[u8]| libc::iovec { iov_base: data.as_ptr().cast_mut().cast(), iov_len: data.len() };
        parts[index] = [part(packets[index].head), part(packets[index].data)];
        messages[index].msg_hdr.msg_iov = parts[index].as_mut_ptr();
        messages[index].msg_hdr.msg_iovlen = 2;
    }
    let flags = libc::MSG_DONTWAIT;
    let sent = unsafe { libc::sendmmsg(socket.as_raw_fd(), messages.as_mut_ptr(), count as libc::c_uint, flags as _) };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}
