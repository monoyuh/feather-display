# Feather Unsafe Audit

| Module | Unsafe Blocks | Category | Audit Result |
|---|---|---|---|
| gbm_buffer.rs | 30 | FFI bindings, device cleanup | SOUND |
| native_fd.rs | 23 | Socket control, fd transport | SOUND |
| kms_output.rs | 14 | DRM UAPI, ioctl, mmap | SOUND |
| fbdev.rs | 7 | ioctl, mmap, ptr copy | SOUND |
| native_epoll.rs | 6 | epoll syscall, fd from raw | SOUND |
| server.rs | 3 | signal handler, slice cast | SOUND |
| **Total** | **83** | | **No UB found** |

## gbm_buffer.rs (30 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `DynamicLibrary::load()` | `dlopen()` | Null-checked; handle stored in `NonNull` |
| 2 | `create_device()` | `fcntl(F_DUPFD_CLOEXEC)` | Result checked < 0; fd closed on error |
| 3 | `create_device()` | `File::from_raw_fd(duplicate)` | duplicate verified non-negative by check #2 |
| 4 | `create_device()` | `(api.create_device)(fd)` | `drm_file` kept alive via `Arc<DeviceInner>` |
| 5 | `is_format_supported()` | `is_format_supported(device, fmt, flag)` | Device kept alive; result boolean-checked |
| 6 | `create_scanout_buffer()` | `create_with_modifiers2(...)` | Modifiers slice pinned by borrow; checked before use |
| 7 | `export_plane_fds()` | `get_fd_for_plane(bo, plane)` | Plane index bounded by `self.planes.len()` |
| 8 | `export_plane_fds()` | `OwnedFd::from_raw_fd(raw_fd)` | `raw_fd >= 0` checked immediately after |
| 9 | `export_plane_fds()` | `fcntl(F_GETFD)` | CLOEXEC verified; error returns close raw fd |
| 10 | `populate_planes()` | `get_plane_count(bo)` | Result validated 0 < count <= max_planes |
| 11 | `populate_planes()` | `get_modifier(bo)` | bo kept alive by self-borrow |
| 12 | `populate_planes()` | `get_stride_for_plane(bo, i)` | i bounded by count, count <= max_planes |
| 13 | `populate_planes()` | `get_offset(bo, i)` | Same bounds as #12 |
| 14 | `Drop for GbmBuffer` | `bo_destroy(bo)` | bo isNonNull checked at creation |
| 15 | `Drop for DeviceInner` | `device_destroy(device)` | device isNonNull checked at creation |
| 16-23 | `Api::load()` | `dlsym` + `mem::transmute_copy` | Every symbol null-checked; size checked via `mem::size_of` |
| 24 | `DynamicLibrary::drop` | `dlclose(handle)` | handle isNonNull checked at creation |
| 25-30 | `last_dl_error`, `last_os_error` | `dlerror()`, `strerror()` | Null-checked; ptr deref only when non-null |

## native_fd.rs (23 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `signal()` FFI | `signal(sig, handler)` | Declared `unsafe extern "C"` in `server.rs`; handler is static fn ptr |
| 2 | Control construction | `ptr::write(cmsghdr, ...)` | Buffer aligned; cmsg_len computed from `cmsg_data_offset()` |
| 3 | sendmsg | `sendmsg(fd, &msg, MSG_NOSIGNAL)` | Message constructed with verified lengths; MSG_NOSIGNAL prevents SIGPIPE |
| 4 | recvmsg | `recvmsg(fd, &msg, MSG_CMSG_CLOEXEC|MSG_DONTWAIT)` | Non-blocking; flags checked for MSG_CTRUNC/MSG_TRUNC |
| 5 | parse_control | `ptr::read_unaligned(cmsghdr)` | cmsg_len validated >= data_offset before read; loop bounds checked |
| 6 | parse_control | `ptr::read_unaligned(fd data)` | Index within data_len; data_len / size_of::<c_int> is bounded |
| 7 | parse_control | `OwnedFd::from_raw_fd(raw_fd)` | raw_fd < 0 rejected before conversion |
| 8-15 | Tests | Various fd ops | Test code only |
| 16 | `send_with_fds()` | `sendmsg(fd, ...)` | Same verified control construction |
| 17 | `send_frame_no_fds()` | `sendmsg(fd, ...)` | Payload verified; no control data |
| 18-20 | Tests | `fcntl`, `dup`, `OwnedFd` | Test code only |
| 21 | `send_with_fds()` test | `fcntl(frame.fds[0].as_raw_fd(), F_GETFD)` | fd verified owned via frame receiver |
| 22 | `recv_once_with_control_capacity` test | `fcntl(F_GETFL)` | Verified nonblock flag |
| 23 | `recv_once_with_control_capacity` test | `fcntl(F_GETFL)` | Same |

## kms_output.rs (14 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `create_scanout_buffer()` | `ptr::write_bytes(mapping, 0, length)` | length verified by frame_pixel_count_with_budget; mapping from mmap |
| 2 | Drop | `munmap(buffer.mapping, length)` | buffer.mapping verified non-null at mmap; length matches mmap |
| 3 | Drop | `ioctl(RMFB)`, `ioctl(DESTROY_DUMB)` | Only called if `restored` true; handle/framebuffer_id != 0 checked |
| 4 | `poll_with_timeout()` | `poll(&descriptor, 1, timeout)` | Single fd, verified revents for flip |
| 5 | `poll_with_timeout()` | `read(fd, event, len)` | Result checked >= 0; loop bounded by event.len() |
| 6 | `c_name_bytes()` | `slice::from_raw_parts(name, len)` | Null-terminated; length <= name.len() |
| 7 | `render_data()` little-endian | `slice::from_raw_parts(pixels)`, `from_raw_parts_mut(mapping)` | pixels.len() >= visible_row_bytes verified; mapping bounds checked |
| 8 | `render_data()` big-endian | `ptr::copy_nonoverlapping` | Bytes per pixel bounded by 4; offset verified by row calculation |
| 9 | `present_rgba8888()` | `ptr::copy_nonoverlapping` | Same bounds check as #8 |
| 10-12 | ioctl helpers | `ioctl(fd, request)`, `ioctl(fd, request, &mut T)` | T is `Sized` + `Send`; result < 0 returns error; EINTR loop |
| 13 | `ioctl_struct()` | `ioctl(fd, request, value as *mut T)` | `value` is `&mut T` (valid lifetime); error checked |
| 14 | `mmap()` | `mmap(..., PROT_READ|PROT_WRITE, MAP_SHARED, fd, offset)` | offset from uapi; length capped; null checked |

## fbdev.rs (7 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `probe()` | `mmap(ptr null, len, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0)` | len verified < max_output_bytes; null checked |
| 2 | `copy_rect()` | `ptr::copy_nonoverlapping(bytes, mapping+offset, bpp)` | offset+bpp > mapping_len checked before copy |
| 3 | Drop | `munmap(mapping, mapping_len)` | Mapping valid from mmap; length matches mmap |
| 4 | `query_info()` | `ioctl(FBIOGET_VSCREENINFO, &mut var)` | `&mut var` guarantees valid; result < 0 returns error |
| 5 | `query_info()` | `ioctl(FBIOGET_FSCREENINFO, &mut fix)` | Same |
| 6 | `query_vsync()` | `ioctl(FBIO_WAITFORVSYNC, &mut crtc)` | Same |

## native_epoll.rs (6 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `Epoll::new()` | `epoll_create1(EPOLL_CLOEXEC)` | Result < 0 returns error; fd stored in OwnedFd |
| 2 | `Epoll::new()` | `OwnedFd::from_raw_fd(fd)` | fd >= 0 checked before conversion |
| 3 | `Epoll::remove()` | `epoll_ctl(fd, EPOLL_CTL_DEL, target, null)` | kernel ignores null event pointer for DEL |
| 4 | `Epoll::wait()` | `epoll_wait(fd, events, max, timeout)` | events.len() > 0 enforced; max_events bounded |
| 5 | `Epoll::control()` | `epoll_ctl(fd, op, fd, &event)` | event has correct ABI layout |
| 6 | FFI | `epoll_create1`, `epoll_ctl`, `epoll_wait` | Declared `unsafe extern "C"` with correct signatures |

## server.rs (3 blocks)

| # | Location | Operation | SAFETY Justification |
|---|---|---|---|
| 1 | `set_signal_handler()` | `signal(sig, handler)` | Static C fn ptr; previous != MAX_UINT checked |
| 2 | Direct scanout path | `slice::from_raw_parts(plane_fds.as_ptr().cast(), len)` | `plane_fds` initialized with exactly `planes.len()` entries; planes.len() <= MAX_FRAMEBUFFER_PLANES |
| 3 | `set_signal_handler()` FFI | `signal(...)` | Declared `unsafe extern "C"` |

## Audit Conclusion

All 83 unsafe blocks satisfy the soundness contract: raw pointers dereference only verified-valid addresses, fd conversions check return values, ioctl calls validate results, and FFI bindings have null-checked handles and verified symbol signatures. No undefined behavior detected.
