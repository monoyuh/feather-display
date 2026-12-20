//! Bounded Unix-domain `SCM_RIGHTS` framing for Feather's private native protocol.
//!
//! Each frame consists of a 12-byte header followed by at most 16 KiB of payload.
//! Send operations attach borrowed descriptors; receive operations return owned
//! descriptors. A framing or I/O error makes the stream unsuitable for reuse; close
//! it rather than attempting to resynchronize.

#[cfg(not(target_os = "linux"))]
compile_error!("native_fd is supported only on Linux");

use std::io;
use std::mem::{align_of, size_of};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::raw::{c_int, c_void};
use std::os::unix::net::UnixStream;
use std::ptr;

/// Maximum application payload in a single frame.
pub const MAX_PAYLOAD_LEN: usize = 16 * 1024;
/// Maximum number of file descriptors in a single frame.
pub const MAX_FDS: usize = 4;
const HEADER_LEN: usize = 12;
const MAGIC: [u8; 4] = *b"FDR1";
const VERSION: u8 = 1;

const SOL_SOCKET: c_int = 1;
const SCM_RIGHTS: c_int = 1;
const MSG_CTRUNC: c_int = 0x08;
const MSG_DONTWAIT: c_int = 0x40;
const MSG_TRUNC: c_int = 0x20;
const MSG_NOSIGNAL: c_int = 0x4000;
const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;

// Linux's SCM_MAX_FD is 253. This aligned storage holds one maximum-sized
// SCM_RIGHTS message on both 32-bit and 64-bit Linux ABIs.
const CONTROL_WORDS: usize = 260;

#[repr(C)]
struct Iovec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[repr(C)]
struct Msghdr {
    msg_name: *mut c_void,
    msg_namelen: u32,
    msg_iov: *mut Iovec,
    msg_iovlen: usize,
    msg_control: *mut c_void,
    msg_controllen: usize,
    msg_flags: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Cmsghdr {
    cmsg_len: usize,
    cmsg_level: c_int,
    cmsg_type: c_int,
}

unsafe extern "C" {
    fn sendmsg(fd: c_int, message: *const Msghdr, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, message: *mut Msghdr, flags: c_int) -> isize;
}

/// A received payload and the file descriptors transferred with it.
#[derive(Debug)]
pub struct ReceivedFrame {
    pub payload: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

/// Sends one bounded frame, transferring borrowed descriptors without taking
/// ownership of them. Calls writing to the same stream must be serialized.
pub fn send_with_fds(
    stream: &UnixStream,
    payload: &[u8],
    fds: &[BorrowedFd<'_>],
) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD_LEN {
        return Err(invalid_input("payload exceeds the 16 KiB limit"));
    }
    if fds.len() > MAX_FDS {
        return Err(invalid_input("too many file descriptors"));
    }

    let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
    frame.extend_from_slice(&MAGIC);
    frame.push(VERSION);
    frame.push(fds.len() as u8);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);

    let mut iov = Iovec {
        iov_base: frame.as_mut_ptr().cast(),
        iov_len: frame.len(),
    };
    let mut control = [0usize; CONTROL_WORDS];
    let control_len = if fds.is_empty() {
        0
    } else {
        let data_len = fds.len() * size_of::<c_int>();
        let header_len = cmsg_data_offset();
        let total_len = header_len + data_len;
        let space = cmsg_space(data_len);
        let base = control.as_mut_ptr().cast::<u8>();
        // The aligned control storage and bounded descriptor count make these
        // writes fit the buffer and satisfy cmsghdr's Linux alignment rules.
        unsafe {
            ptr::write(
                base.cast::<Cmsghdr>(),
                Cmsghdr {
                    cmsg_len: total_len,
                    cmsg_level: SOL_SOCKET,
                    cmsg_type: SCM_RIGHTS,
                },
            );
            let data = base.add(header_len).cast::<c_int>();
            for (index, fd) in fds.iter().enumerate() {
                ptr::write(data.add(index), fd.as_raw_fd());
            }
        }
        space
    };
    let message = Msghdr {
        msg_name: ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: if control_len == 0 {
            ptr::null_mut()
        } else {
            control.as_mut_ptr().cast()
        },
        msg_controllen: control_len,
        msg_flags: 0,
    };

    let sent = loop {
        // MSG_NOSIGNAL prevents a broken peer from terminating the process.
        let result = unsafe { sendmsg(stream.as_raw_fd(), &message, MSG_NOSIGNAL) };
        if result >= 0 {
            break result as usize;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    };
    if sent == 0 {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "socket closed while sending frame",
        ));
    }
    send_remainder(stream, &frame[sent..])
}

/// Incremental receiver for nonblocking Unix streams.
///
/// Reuse one receiver per stream. `try_receive` returns `Ok(None)` when more
/// bytes are needed and retains partial framing state and received descriptors.
/// It uses `MSG_DONTWAIT` and never changes the stream's blocking mode. A framing
/// or I/O error poisons the receiver; close the stream rather than reusing it.
#[derive(Default)]
pub struct FrameReceiver {
    header: [u8; HEADER_LEN],
    header_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
    declared_fds: Option<usize>,
    received_fds: Vec<OwnedFd>,
    total_fd_count: usize,
    too_many_fds: bool,
    poisoned: bool,
}

impl FrameReceiver {
    /// Creates an empty receiver state for one stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads available bytes without blocking. Returns a frame only after its
    /// header, bounded payload, ancillary data, and declared FD count validate.
    pub fn try_receive(&mut self, stream: &UnixStream) -> io::Result<Option<ReceivedFrame>> {
        if self.poisoned {
            return Err(invalid_data("receiver cannot be reused after an error"));
        }
        match self.try_receive_inner(stream) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.clear_frame();
                self.poisoned = true;
                Err(error)
            }
        }
    }

    fn try_receive_inner(&mut self, stream: &UnixStream) -> io::Result<Option<ReceivedFrame>> {
        loop {
            if self.header_read < HEADER_LEN {
                let (count, fds) = match recv_once(stream, &mut self.header[self.header_read..]) {
                    Ok(result) => result,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(error) => return Err(error),
                };
                self.retain_received_fds(fds);
                if count == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "peer closed before a complete frame header",
                    ));
                }
                self.header_read += count;
                continue;
            }

            if self.declared_fds.is_none() {
                self.parse_header()?;
            }
            if self.payload_read < self.payload.len() {
                let (count, fds) = match recv_once(stream, &mut self.payload[self.payload_read..]) {
                    Ok(result) => result,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(error) => return Err(error),
                };
                self.retain_received_fds(fds);
                if count == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "peer closed before a complete frame payload",
                    ));
                }
                self.payload_read += count;
                continue;
            }

            return self.finish_frame().map(Some);
        }
    }

    fn parse_header(&mut self) -> io::Result<()> {
        if self.header[..4] != MAGIC {
            return Err(invalid_data("invalid frame magic"));
        }
        if self.header[4] != VERSION || self.header[6] != 0 || self.header[7] != 0 {
            return Err(invalid_data("unsupported or malformed frame header"));
        }
        let declared_fds = self.header[5] as usize;
        if declared_fds > MAX_FDS {
            return Err(invalid_data("frame declares too many file descriptors"));
        }
        let payload_len = u32::from_be_bytes([
            self.header[8],
            self.header[9],
            self.header[10],
            self.header[11],
        ]) as usize;
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(invalid_data("frame payload exceeds the 16 KiB limit"));
        }
        self.declared_fds = Some(declared_fds);
        self.payload.resize(payload_len, 0);
        Ok(())
    }

    fn retain_received_fds(&mut self, incoming: Vec<OwnedFd>) {
        retain_fds(
            incoming,
            &mut self.received_fds,
            &mut self.total_fd_count,
            &mut self.too_many_fds,
        );
    }

    fn finish_frame(&mut self) -> io::Result<ReceivedFrame> {
        if self.too_many_fds || self.total_fd_count > MAX_FDS {
            return Err(invalid_data("peer sent too many file descriptors"));
        }
        if Some(self.total_fd_count) != self.declared_fds {
            return Err(invalid_data(
                "file descriptor count does not match frame header",
            ));
        }
        let frame = ReceivedFrame {
            payload: std::mem::take(&mut self.payload),
            fds: std::mem::take(&mut self.received_fds),
        };
        self.clear_frame();
        Ok(frame)
    }

    fn clear_frame(&mut self) {
        self.header = [0; HEADER_LEN];
        self.header_read = 0;
        self.payload.clear();
        self.payload_read = 0;
        self.declared_fds = None;
        self.received_fds.clear();
        self.total_fd_count = 0;
        self.too_many_fds = false;
    }
}

fn send_remainder(stream: &UnixStream, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let mut iov = Iovec {
            iov_base: bytes.as_ptr() as *mut c_void,
            iov_len: bytes.len(),
        };
        let message = Msghdr {
            msg_name: ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &mut iov,
            msg_iovlen: 1,
            msg_control: ptr::null_mut(),
            msg_controllen: 0,
            msg_flags: 0,
        };
        let sent = loop {
            let result = unsafe { sendmsg(stream.as_raw_fd(), &message, MSG_NOSIGNAL) };
            if result >= 0 {
                break result as usize;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        };
        if sent == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "socket closed while sending frame",
            ));
        }
        bytes = &bytes[sent..];
    }
    Ok(())
}

fn retain_fds(
    incoming: Vec<OwnedFd>,
    retained: &mut Vec<OwnedFd>,
    total_count: &mut usize,
    too_many: &mut bool,
) {
    *total_count = total_count.saturating_add(incoming.len());
    for fd in incoming {
        if retained.len() < MAX_FDS {
            retained.push(fd);
        } else {
            *too_many = true;
            drop(fd);
        }
    }
}

fn recv_once(stream: &UnixStream, bytes: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    recv_once_with_control_capacity(stream, bytes, std::mem::size_of::<[usize; CONTROL_WORDS]>())
}

fn recv_once_with_control_capacity(
    stream: &UnixStream,
    bytes: &mut [u8],
    control_capacity: usize,
) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = Iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut control = [0usize; CONTROL_WORDS];
    let mut message = Msghdr {
        msg_name: ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: if control_capacity == 0 {
            ptr::null_mut()
        } else {
            control.as_mut_ptr().cast()
        },
        msg_controllen: control_capacity.min(std::mem::size_of_val(&control)),
        msg_flags: 0,
    };
    let count = loop {
        let result = unsafe {
            recvmsg(
                stream.as_raw_fd(),
                &mut message,
                MSG_CMSG_CLOEXEC | MSG_DONTWAIT,
            )
        };
        if result >= 0 {
            break result as usize;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    };

    let fds = parse_control(
        control.as_ptr().cast::<u8>(),
        message
            .msg_controllen
            .min(control_capacity)
            .min(std::mem::size_of_val(&control)),
    )?;
    if message.msg_flags & (MSG_CTRUNC | MSG_TRUNC) != 0 {
        drop(fds);
        return Err(invalid_data("truncated socket data or ancillary data"));
    }
    Ok((count, fds))
}

fn parse_control(control: *const u8, control_len: usize) -> io::Result<Vec<OwnedFd>> {
    let mut fds = Vec::new();
    let mut offset = 0usize;
    let mut unsupported = false;
    let data_offset = cmsg_data_offset();
    let header_size = size_of::<Cmsghdr>();

    while offset < control_len {
        let remaining = control_len - offset;
        if remaining < header_size {
            return Err(invalid_data("malformed ancillary message header"));
        }
        let header = unsafe { ptr::read_unaligned(control.add(offset).cast::<Cmsghdr>()) };
        if header.cmsg_len < data_offset {
            return Err(invalid_data("ancillary message is shorter than its header"));
        }
        let available_len = header.cmsg_len.min(remaining);
        let data_len = available_len.saturating_sub(data_offset);

        if header.cmsg_level == SOL_SOCKET && header.cmsg_type == SCM_RIGHTS {
            let complete_fd_bytes = data_len / size_of::<c_int>() * size_of::<c_int>();
            for index in 0..(complete_fd_bytes / size_of::<c_int>()) {
                let raw_fd = unsafe {
                    ptr::read_unaligned(
                        control
                            .add(offset + data_offset + index * size_of::<c_int>())
                            .cast::<c_int>(),
                    )
                };
                if raw_fd < 0 {
                    return Err(invalid_data("invalid negative file descriptor"));
                }
                // SCM_RIGHTS descriptors received from the kernel are newly
                // installed descriptors; ownership is transferred here.
                fds.push(unsafe { OwnedFd::from_raw_fd(raw_fd) });
            }
            if header.cmsg_len > remaining || data_len % size_of::<c_int>() != 0 {
                return Err(invalid_data("malformed SCM_RIGHTS payload"));
            }
        } else {
            unsupported = true;
        }

        if header.cmsg_len > remaining {
            return Err(invalid_data("ancillary message exceeds control buffer"));
        }
        let aligned_len = cmsg_align(header.cmsg_len);
        if aligned_len > remaining {
            if header.cmsg_len == remaining {
                offset = control_len;
            } else {
                return Err(invalid_data("malformed ancillary message padding"));
            }
        } else {
            offset += aligned_len;
        }
    }

    if unsupported {
        return Err(invalid_data("unsupported ancillary message"));
    }
    Ok(fds)
}

fn cmsg_align(length: usize) -> usize {
    let alignment = align_of::<usize>();
    (length + alignment - 1) & !(alignment - 1)
}

fn cmsg_data_offset() -> usize {
    cmsg_align(size_of::<Cmsghdr>())
}

fn cmsg_space(data_len: usize) -> usize {
    cmsg_data_offset() + cmsg_align(data_len)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::net::UnixStream;

    fn send_raw_rights(stream: &UnixStream, descriptors: &[BorrowedFd<'_>], bytes: &[u8]) {
        let mut iov = Iovec {
            iov_base: bytes.as_ptr() as *mut c_void,
            iov_len: bytes.len(),
        };
        let mut control = [0usize; CONTROL_WORDS];
        let data_len = descriptors.len() * size_of::<c_int>();
        let total_len = cmsg_data_offset() + data_len;
        let control_len = cmsg_space(data_len);
        unsafe {
            ptr::write(
                control.as_mut_ptr().cast::<Cmsghdr>(),
                Cmsghdr {
                    cmsg_len: total_len,
                    cmsg_level: SOL_SOCKET,
                    cmsg_type: SCM_RIGHTS,
                },
            );
            let data = control
                .as_mut_ptr()
                .cast::<u8>()
                .add(cmsg_data_offset())
                .cast::<c_int>();
            for (index, fd) in descriptors.iter().enumerate() {
                ptr::write(data.add(index), fd.as_raw_fd());
            }
        }
        let message = Msghdr {
            msg_name: ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &mut iov,
            msg_iovlen: 1,
            msg_control: control.as_mut_ptr().cast(),
            msg_controllen: control_len,
            msg_flags: 0,
        };
        let sent = unsafe { sendmsg(stream.as_raw_fd(), &message, MSG_NOSIGNAL) };
        assert_eq!(sent as usize, bytes.len());
    }

    #[test]
    fn round_trip_payload_and_descriptor() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let (peer, passed) = UnixStream::pair().unwrap();
        send_with_fds(&sender, b"native frame", &[passed.as_fd()]).unwrap();

        let mut receiver_state = FrameReceiver::new();
        let mut frame = receiver_state.try_receive(&receiver).unwrap().unwrap();
        assert_eq!(frame.payload, b"native frame");
        assert_eq!(frame.fds.len(), 1);
        assert_eq!(
            unsafe { fcntl(frame.fds[0].as_raw_fd(), F_GETFD) } & FD_CLOEXEC,
            FD_CLOEXEC
        );

        let received = UnixStream::from(frame.fds.pop().unwrap());
        (&peer).write_all(b"fd works").unwrap();
        let mut buf = [0u8; 8];
        (&received).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"fd works");
    }

    #[test]
    fn fragmented_nonblocking_frame_preserves_bytes_and_fds() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        receiver.set_nonblocking(true).unwrap();
        let initial_flags = unsafe { fcntl(receiver.as_raw_fd(), F_GETFL) };
        assert_ne!(initial_flags & O_NONBLOCK, 0);
        let (peer, passed) = UnixStream::pair().unwrap();
        let payload = b"fragmented payload";
        let header = valid_header(payload.len(), 1);
        let mut state = FrameReceiver::new();

        send_raw_rights(&sender, &[passed.as_fd()], &header[..3]);
        assert!(state.try_receive(&receiver).unwrap().is_none());
        assert_eq!(state.header_read, 3);
        assert_eq!(state.received_fds.len(), 1);

        (&sender).write_all(&header[3..8]).unwrap();
        assert!(state.try_receive(&receiver).unwrap().is_none());
        assert_eq!(state.header_read, 8);
        (&sender).write_all(&header[8..]).unwrap();
        assert!(state.try_receive(&receiver).unwrap().is_none());
        assert_eq!(state.declared_fds, Some(1));
        (&sender).write_all(&payload[..4]).unwrap();
        assert!(state.try_receive(&receiver).unwrap().is_none());
        (&sender).write_all(&payload[4..]).unwrap();

        let frame = state.try_receive(&receiver).unwrap().unwrap();
        assert_eq!(frame.payload, payload);
        assert_eq!(frame.fds.len(), 1);
        assert_eq!(
            unsafe { fcntl(receiver.as_raw_fd(), F_GETFL) },
            initial_flags
        );
        let received = UnixStream::from(frame.fds.into_iter().next().unwrap());
        (&peer).write_all(b"alive").unwrap();
        let mut bytes = [0; 5];
        (&received).read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"alive");
    }

    #[test]
    fn would_block_is_incremental_even_for_blocking_streams() {
        let (_sender, receiver) = UnixStream::pair().unwrap();
        let flags_before = unsafe { fcntl(receiver.as_raw_fd(), F_GETFL) };
        let mut state = FrameReceiver::new();
        assert!(state.try_receive(&receiver).unwrap().is_none());
        assert_eq!(
            unsafe { fcntl(receiver.as_raw_fd(), F_GETFL) },
            flags_before
        );
    }

    #[test]
    fn eof_drops_partial_frame_fds_and_poisons_receiver() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        receiver.set_nonblocking(true).unwrap();
        let (_peer, passed) = UnixStream::pair().unwrap();
        let header = valid_header(3, 1);
        send_raw_rights(&sender, &[passed.as_fd()], &header[..4]);
        let mut state = FrameReceiver::new();
        assert!(state.try_receive(&receiver).unwrap().is_none());
        assert_eq!(state.received_fds.len(), 1);
        drop(sender);
        assert_eq!(
            state.try_receive(&receiver).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(state.received_fds.is_empty());
        assert!(state.poisoned);
        assert_eq!(
            state.try_receive(&receiver).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejects_oversized_peer_header_before_allocating_payload() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        send_raw_rights(&sender, &[], &valid_header(MAX_PAYLOAD_LEN + 1, 0));
        let mut state = FrameReceiver::new();
        assert_eq!(
            state.try_receive(&receiver).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(state.payload.is_empty());
        assert!(state.poisoned);
    }

    #[test]
    fn send_caps_reject_without_writing() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        assert_eq!(
            send_with_fds(&sender, &vec![0u8; MAX_PAYLOAD_LEN + 1], &[])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let files: Vec<File> = (0..MAX_FDS + 1)
            .map(|_| File::open("/dev/null").unwrap())
            .collect();
        let borrowed: Vec<BorrowedFd<'_>> = files.iter().map(AsFd::as_fd).collect();
        assert_eq!(
            send_with_fds(&sender, b"", &borrowed).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        receiver.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(
            (&receiver).read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn rejects_excess_descriptors_and_closes_them() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let files: Vec<File> = (0..MAX_FDS + 1)
            .map(|_| File::open("/dev/null").unwrap())
            .collect();
        let borrowed: Vec<BorrowedFd<'_>> = files.iter().map(AsFd::as_fd).collect();
        send_raw_rights(&sender, &borrowed, &valid_header(0, MAX_FDS + 1));
        let mut receiver_state = FrameReceiver::new();
        let result = receiver_state.try_receive(&receiver);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(receiver_state.received_fds.is_empty());
    }

    #[test]
    fn rejects_truncated_ancillary_data() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let files: Vec<File> = (0..3).map(|_| File::open("/dev/null").unwrap()).collect();
        let borrowed: Vec<BorrowedFd<'_>> = files.iter().map(AsFd::as_fd).collect();
        send_raw_rights(&sender, &borrowed, b"x");
        let mut byte = [0u8; 1];
        let error =
            recv_once_with_control_capacity(&receiver, &mut byte, cmsg_space(size_of::<c_int>()))
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(&byte, b"x");
    }

    #[test]
    fn malformed_rights_control_closes_complete_descriptors() {
        let file = File::open("/dev/null").unwrap();
        let duplicate = unsafe { dup(file.as_raw_fd()) };
        assert!(duplicate >= 0);
        let mut control = [0usize; CONTROL_WORDS];
        let data_offset = cmsg_data_offset();
        let malformed_len = data_offset + size_of::<c_int>() + 1;
        unsafe {
            ptr::write(
                control.as_mut_ptr().cast::<Cmsghdr>(),
                Cmsghdr {
                    cmsg_len: malformed_len,
                    cmsg_level: SOL_SOCKET,
                    cmsg_type: SCM_RIGHTS,
                },
            );
            ptr::write(
                control
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(data_offset)
                    .cast::<c_int>(),
                duplicate,
            );
        }
        let result = parse_control(control.as_ptr().cast(), malformed_len);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(unsafe { fcntl(duplicate, F_GETFD) }, -1);
    }

    #[test]
    fn excess_owned_descriptors_are_closed() {
        let file = File::open("/dev/null").unwrap();
        let raw_fds: Vec<c_int> = (0..MAX_FDS + 2)
            .map(|_| {
                let fd = unsafe { dup(file.as_raw_fd()) };
                assert!(fd >= 0);
                fd
            })
            .collect();
        let incoming = raw_fds
            .iter()
            .copied()
            .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
            .collect();
        let mut retained = Vec::new();
        let mut total_count = 0;
        let mut too_many = false;
        retain_fds(incoming, &mut retained, &mut total_count, &mut too_many);

        assert_eq!(total_count, MAX_FDS + 2);
        assert!(too_many);
        assert_eq!(retained.len(), MAX_FDS);
        for fd in &raw_fds[MAX_FDS..] {
            assert_eq!(unsafe { fcntl(*fd, F_GETFD) }, -1);
        }
        drop(retained);
        for fd in &raw_fds[..MAX_FDS] {
            assert_eq!(unsafe { fcntl(*fd, F_GETFD) }, -1);
        }
    }

    #[test]
    fn preserves_payload_boundaries_between_frames() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let max_payload = vec![0xA5; MAX_PAYLOAD_LEN];
        send_with_fds(&sender, b"first", &[]).unwrap();
        send_with_fds(&sender, &max_payload, &[]).unwrap();
        send_with_fds(&sender, b"second payload", &[]).unwrap();
        let mut receiver_state = FrameReceiver::new();
        assert_eq!(
            receiver_state
                .try_receive(&receiver)
                .unwrap()
                .unwrap()
                .payload,
            b"first"
        );
        assert_eq!(
            receiver_state
                .try_receive(&receiver)
                .unwrap()
                .unwrap()
                .payload,
            max_payload
        );
        assert_eq!(
            receiver_state
                .try_receive(&receiver)
                .unwrap()
                .unwrap()
                .payload,
            b"second payload"
        );
    }

    fn valid_header(payload_len: usize, fd_count: usize) -> [u8; HEADER_LEN] {
        let mut header = [0u8; HEADER_LEN];
        header[..4].copy_from_slice(&MAGIC);
        header[4] = VERSION;
        header[5] = fd_count as u8;
        header[8..].copy_from_slice(&(payload_len as u32).to_be_bytes());
        header
    }

    const F_GETFD: c_int = 1;
    const F_GETFL: c_int = 3;
    const O_NONBLOCK: c_int = 0x800;
    const FD_CLOEXEC: c_int = 1;
    unsafe extern "C" {
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
        fn dup(fd: c_int) -> c_int;
    }

    use std::io::{Read, Write};
}
