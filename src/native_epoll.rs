//! Small, allocation-free epoll support for Feather's custom-protocol event loop.
//!
//! The kernel's `epoll_event` ABI differs by architecture: Linux x86_64 uses a
//! packed 12-byte structure, while aarch64 uses the naturally aligned 16-byte
//! structure. This module deliberately supports only those verified ABIs.

#[cfg(not(target_os = "linux"))]
compile_error!("native_epoll is supported only on Linux");

#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
compile_error!("native_epoll supports only the verified Linux x86_64 and aarch64 epoll ABIs");

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod imp {
    use std::fmt;
    use std::io;
    use std::ops::{BitOr, BitOrAssign};
    use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
    use std::time::Duration;

    const EPOLL_CLOEXEC: i32 = 0x80000;
    const EPOLL_CTL_ADD: i32 = 1;
    const EPOLL_CTL_DEL: i32 = 2;
    const EPOLL_CTL_MOD: i32 = 3;

    const EPOLLIN: u32 = 0x001;
    const EPOLLPRI: u32 = 0x002;
    const EPOLLOUT: u32 = 0x004;
    const EPOLLERR: u32 = 0x008;
    const EPOLLHUP: u32 = 0x010;
    const EPOLLRDHUP: u32 = 0x2000;
    const EPOLLONESHOT: u32 = 1 << 30;
    const EPOLLET: u32 = 1 << 31;

    const EINVAL: i32 = 22;
    const EIO: i32 = 5;

    /// Kernel event storage. Its layout intentionally matches Linux's
    /// architecture-specific `struct epoll_event`.
    #[cfg(target_arch = "x86_64")]
    #[repr(C, packed)]
    #[derive(Clone, Copy, Default)]
    pub struct Event {
        events: u32,
        data: u64,
    }

    #[cfg(target_arch = "aarch64")]
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Event {
        events: u32,
        data: u64,
    }

    #[cfg(target_arch = "x86_64")]
    const _: [(); 12] = [(); std::mem::size_of::<Event>()];
    #[cfg(target_arch = "aarch64")]
    const _: [(); 16] = [(); std::mem::size_of::<Event>()];

    impl Event {
        /// Readiness reported by the kernel for this event.
        pub fn readiness(&self) -> Ready {
            Ready(self.events)
        }

        /// The opaque value supplied when this descriptor was registered.
        pub fn user_data(&self) -> u64 {
            self.data
        }
    }

    impl fmt::Debug for Event {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Event")
                .field("readiness", &self.readiness())
                .field("user_data", &self.user_data())
                .finish()
        }
    }

    /// Readiness bits returned by epoll.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Ready(u32);

    impl Ready {
        pub const READABLE: Self = Self(EPOLLIN);
        pub const PRIORITY: Self = Self(EPOLLPRI);
        pub const WRITABLE: Self = Self(EPOLLOUT);
        pub const ERROR: Self = Self(EPOLLERR);
        pub const HANGUP: Self = Self(EPOLLHUP);
        pub const READ_CLOSED: Self = Self(EPOLLRDHUP);

        /// Whether all bits in `other` are present.
        pub const fn contains(self, other: Self) -> bool {
            self.0 & other.0 == other.0
        }

        /// Return the raw Linux readiness bits, including any future kernel bits.
        pub const fn bits(self) -> u32 {
            self.0
        }
    }

    /// Conditions requested when registering or modifying a descriptor.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Interest(u32);

    impl Interest {
        pub const EMPTY: Self = Self(0);
        pub const READABLE: Self = Self(EPOLLIN);
        pub const PRIORITY: Self = Self(EPOLLPRI);
        pub const WRITABLE: Self = Self(EPOLLOUT);
        pub const READ_CLOSED: Self = Self(EPOLLRDHUP);
        pub const EDGE_TRIGGERED: Self = Self(EPOLLET);
        pub const ONE_SHOT: Self = Self(EPOLLONESHOT);

        pub const fn contains(self, other: Self) -> bool {
            self.0 & other.0 == other.0
        }
    }

    impl BitOr for Interest {
        type Output = Self;

        fn bitor(self, rhs: Self) -> Self::Output {
            Self(self.0 | rhs.0)
        }
    }

    impl BitOrAssign for Interest {
        fn bitor_assign(&mut self, rhs: Self) {
            self.0 |= rhs.0;
        }
    }

    /// How long [`Epoll::wait`] may block.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum WaitTimeout {
        /// Wait until an event arrives.
        Infinite,
        /// Return immediately if no event is ready.
        NonBlocking,
        /// Wait for at most this duration. Positive sub-millisecond durations
        /// are rounded up to 1 ms; very long durations are capped at `i32::MAX`
        /// milliseconds, the largest timeout accepted by `epoll_wait`.
        After(Duration),
    }

    /// The epoll operation that failed.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Operation {
        Create,
        Register,
        Modify,
        Remove,
        Wait,
    }

    impl Operation {
        const fn as_str(self) -> &'static str {
            match self {
                Self::Create => "create",
                Self::Register => "register",
                Self::Modify => "modify",
                Self::Remove => "remove",
                Self::Wait => "wait",
            }
        }
    }

    /// An epoll error preserving the Linux errno value without allocating.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub struct EpollError {
        operation: Operation,
        errno: i32,
    }

    impl EpollError {
        fn from_last_os_error(operation: Operation) -> Self {
            let errno = io::Error::last_os_error().raw_os_error().unwrap_or(EIO);
            Self { operation, errno }
        }

        fn new(operation: Operation, errno: i32) -> Self {
            Self { operation, errno }
        }

        pub const fn operation(self) -> Operation {
            self.operation
        }

        /// The errno returned by the failing operation, or `EINVAL` for an
        /// invalid wrapper argument such as an empty event buffer.
        pub const fn errno(self) -> i32 {
            self.errno
        }
    }

    impl fmt::Display for EpollError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "epoll {} failed (errno {}: {})",
                self.operation.as_str(),
                self.errno,
                io::Error::from_raw_os_error(self.errno)
            )
        }
    }

    impl std::error::Error for EpollError {}

    /// An owning, close-on-exec epoll descriptor.
    pub struct Epoll {
        fd: OwnedFd,
    }

    impl Epoll {
        /// Create a new close-on-exec epoll instance.
        pub fn new() -> Result<Self, EpollError> {
            // SAFETY: epoll_create1 takes a flags integer and returns a new fd.
            let fd = unsafe { epoll_create1(EPOLL_CLOEXEC) };
            if fd < 0 {
                return Err(EpollError::from_last_os_error(Operation::Create));
            }

            // SAFETY: a nonnegative return from epoll_create1 is a newly-owned fd.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            Ok(Self { fd })
        }

        /// Register a borrowed descriptor and associate opaque caller data.
        pub fn register(
            &self,
            fd: BorrowedFd<'_>,
            interest: Interest,
            user_data: u64,
        ) -> Result<(), EpollError> {
            self.control(
                Operation::Register,
                EPOLL_CTL_ADD,
                fd.as_raw_fd(),
                interest,
                user_data,
            )
        }

        /// Replace a registered descriptor's interests and opaque caller data.
        pub fn modify(
            &self,
            fd: BorrowedFd<'_>,
            interest: Interest,
            user_data: u64,
        ) -> Result<(), EpollError> {
            self.control(
                Operation::Modify,
                EPOLL_CTL_MOD,
                fd.as_raw_fd(),
                interest,
                user_data,
            )
        }

        /// Remove a descriptor from this epoll instance.
        pub fn remove(&self, fd: BorrowedFd<'_>) -> Result<(), EpollError> {
            // Linux ignores the event pointer for EPOLL_CTL_DEL.
            // SAFETY: the epoll fd and target fd are valid for the duration of the call.
            let result = unsafe {
                epoll_ctl(
                    self.fd.as_raw_fd(),
                    EPOLL_CTL_DEL,
                    fd.as_raw_fd(),
                    std::ptr::null(),
                )
            };
            if result < 0 {
                Err(EpollError::from_last_os_error(Operation::Remove))
            } else {
                Ok(())
            }
        }

        /// Wait into caller-owned storage, returning the number of initialized
        /// events. The kernel writes at most `events.len()` entries; no event
        /// buffer allocation is performed. An empty buffer is rejected because
        /// Linux requires `maxevents` to be positive.
        pub fn wait(
            &self,
            events: &mut [Event],
            timeout: WaitTimeout,
        ) -> Result<usize, EpollError> {
            if events.is_empty() {
                return Err(EpollError::new(Operation::Wait, EINVAL));
            }

            let max_events = events.len().min(i32::MAX as usize) as i32;
            // SAFETY: `events` is writable for `max_events` contiguous ABI-compatible
            // entries, and the epoll fd remains owned for the duration of the call.
            let result = unsafe {
                epoll_wait(
                    self.fd.as_raw_fd(),
                    events.as_mut_ptr(),
                    max_events,
                    timeout_to_millis(timeout),
                )
            };
            if result < 0 {
                Err(EpollError::from_last_os_error(Operation::Wait))
            } else {
                Ok(result as usize)
            }
        }

        fn control(
            &self,
            operation: Operation,
            command: i32,
            fd: RawFd,
            interest: Interest,
            user_data: u64,
        ) -> Result<(), EpollError> {
            let event = Event {
                events: interest.0,
                data: user_data,
            };
            // SAFETY: `event` has the exact kernel ABI layout for supported targets.
            let result =
                unsafe { epoll_ctl(self.fd.as_raw_fd(), command, fd, &event as *const Event) };
            if result < 0 {
                Err(EpollError::from_last_os_error(operation))
            } else {
                Ok(())
            }
        }
    }

    fn timeout_to_millis(timeout: WaitTimeout) -> i32 {
        match timeout {
            WaitTimeout::Infinite => -1,
            WaitTimeout::NonBlocking => 0,
            WaitTimeout::After(duration) => {
                let millis =
                    duration.as_millis() + u128::from(duration.subsec_nanos() % 1_000_000 != 0);
                millis.min(i32::MAX as u128) as i32
            }
        }
    }

    #[link(name = "c")]
    unsafe extern "C" {
        fn epoll_create1(flags: i32) -> i32;
        fn epoll_ctl(epfd: i32, op: i32, fd: i32, event: *const Event) -> i32;
        fn epoll_wait(epfd: i32, events: *mut Event, maxevents: i32, timeout: i32) -> i32;
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read, Write};
        use std::os::fd::AsFd;
        use std::os::unix::net::UnixStream;

        #[test]
        fn dispatches_readability_and_user_data() {
            let (reader, mut writer) = UnixStream::pair().unwrap();
            let epoll = Epoll::new().unwrap();
            epoll
                .register(reader.as_fd(), Interest::READABLE, 0xfeed_beef)
                .unwrap();
            writer.write_all(b"x").unwrap();

            let mut events = [Event::default(); 2];
            let count = epoll
                .wait(&mut events, WaitTimeout::After(Duration::from_secs(1)))
                .unwrap();

            assert_eq!(count, 1);
            assert!(events[0].readiness().contains(Ready::READABLE));
            assert_eq!(events[0].user_data(), 0xfeed_beef);
        }

        #[test]
        fn modify_updates_interest_and_user_data_then_remove_stops_dispatch() {
            let (stream, _peer) = UnixStream::pair().unwrap();
            let epoll = Epoll::new().unwrap();
            epoll
                .register(stream.as_fd(), Interest::READABLE, 1)
                .unwrap();
            epoll.modify(stream.as_fd(), Interest::WRITABLE, 2).unwrap();

            let mut events = [Event::default(); 1];
            let count = epoll
                .wait(&mut events, WaitTimeout::After(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(count, 1);
            assert!(events[0].readiness().contains(Ready::WRITABLE));
            assert_eq!(events[0].user_data(), 2);

            epoll.remove(stream.as_fd()).unwrap();
            assert_eq!(
                epoll.wait(&mut events, WaitTimeout::NonBlocking).unwrap(),
                0
            );
        }

        #[test]
        fn event_storage_bounds_each_wait_batch() {
            let (mut reader_a, mut writer_a) = UnixStream::pair().unwrap();
            let (mut reader_b, mut writer_b) = UnixStream::pair().unwrap();
            let epoll = Epoll::new().unwrap();
            epoll
                .register(reader_a.as_fd(), Interest::READABLE, 10)
                .unwrap();
            epoll
                .register(reader_b.as_fd(), Interest::READABLE, 20)
                .unwrap();
            writer_a.write_all(b"a").unwrap();
            writer_b.write_all(b"b").unwrap();

            let mut one_event = [Event::default(); 1];
            let first = epoll
                .wait(&mut one_event, WaitTimeout::After(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(first, 1);
            let first_data = one_event[0].user_data();
            let mut byte = [0];
            match first_data {
                10 => reader_a.read_exact(&mut byte).unwrap(),
                20 => reader_b.read_exact(&mut byte).unwrap(),
                other => panic!("unexpected user data: {other}"),
            }

            let second = epoll
                .wait(&mut one_event, WaitTimeout::After(Duration::from_secs(1)))
                .unwrap();
            assert_eq!(second, 1);
            assert_ne!(one_event[0].user_data(), first_data);
        }

        #[test]
        fn timeout_and_empty_capacity_edges_are_explicit() {
            assert_eq!(timeout_to_millis(WaitTimeout::NonBlocking), 0);
            assert_eq!(timeout_to_millis(WaitTimeout::Infinite), -1);
            assert_eq!(timeout_to_millis(WaitTimeout::After(Duration::ZERO)), 0);
            assert_eq!(
                timeout_to_millis(WaitTimeout::After(Duration::from_nanos(1))),
                1
            );
            assert_eq!(
                timeout_to_millis(WaitTimeout::After(Duration::MAX)),
                i32::MAX
            );

            let epoll = Epoll::new().unwrap();
            let error = epoll.wait(&mut [], WaitTimeout::NonBlocking).unwrap_err();
            assert_eq!(error.operation(), Operation::Wait);
            assert_eq!(error.errno(), EINVAL);
        }

        #[test]
        fn operating_system_errno_is_preserved() {
            let (stream, _peer) = UnixStream::pair().unwrap();
            let epoll = Epoll::new().unwrap();
            epoll
                .register(stream.as_fd(), Interest::READABLE, 1)
                .unwrap();
            let error = epoll
                .register(stream.as_fd(), Interest::READABLE, 2)
                .unwrap_err();
            assert_eq!(error.operation(), Operation::Register);
            assert_eq!(error.errno(), 17); // EEXIST on supported Linux targets.
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub use imp::{Epoll, EpollError, Event, Interest, WaitTimeout};
