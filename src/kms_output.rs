//! A small legacy DRM/KMS output using two bounded XRGB8888 dumb buffers.
//!
//! The UAPI layouts and ioctl numbers below mirror the Linux DRM headers
//! (`drm.h`, `drm_mode.h`, and `asm-generic/ioctl.h`). `KmsOutput` owns one
//! connector/CRTC and requires DRM master. The separate plane capability query
//! is read-only; neither path provides session management or hotplug recovery.

use crate::Color;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::raw::c_ulong;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr::{self, NonNull};

const DRM_IOCTL_BASE: u32 = b'd' as u32;
const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const fn ioc(direction: u32, number: u32, size: usize) -> c_ulong {
    ((direction << IOC_DIRSHIFT)
        | (DRM_IOCTL_BASE << IOC_TYPESHIFT)
        | (number << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)) as c_ulong
}

const fn drm_iowr<T>(number: u32) -> c_ulong {
    ioc(IOC_READ | IOC_WRITE, number, size_of::<T>())
}

const DRM_IOCTL_SET_MASTER: c_ulong = ioc(IOC_NONE, 0x1e, 0);
const DRM_IOCTL_DROP_MASTER: c_ulong = ioc(IOC_NONE, 0x1f, 0);
const DRM_IOCTL_SET_CLIENT_CAP: c_ulong = ioc(IOC_WRITE, 0x0d, size_of::<ModeSetClientCap>());
const DRM_IOCTL_GEM_CLOSE: c_ulong = drm_iowr::<ModeGemClose>(0x09);
const DRM_IOCTL_PRIME_FD_TO_HANDLE: c_ulong = drm_iowr::<ModePrimeHandle>(0x2e);
const DRM_IOCTL_MODE_GETRESOURCES: c_ulong = drm_iowr::<ModeCardResources>(0xa0);
const DRM_IOCTL_MODE_GETCRTC: c_ulong = drm_iowr::<ModeCrtc>(0xa1);
const DRM_IOCTL_MODE_SETCRTC: c_ulong = drm_iowr::<ModeCrtc>(0xa2);
const DRM_IOCTL_MODE_GETENCODER: c_ulong = drm_iowr::<ModeGetEncoder>(0xa6);
const DRM_IOCTL_MODE_GETCONNECTOR: c_ulong = drm_iowr::<ModeGetConnector>(0xa7);
const DRM_IOCTL_MODE_GETPROPBLOB: c_ulong = drm_iowr::<ModeGetBlob>(0xa9);
const DRM_IOCTL_MODE_GETPROPERTY: c_ulong = drm_iowr::<ModeGetProperty>(0xaa);
const DRM_IOCTL_MODE_ADDFB: c_ulong = drm_iowr::<ModeFbCmd>(0xae);
const DRM_IOCTL_MODE_RMFB: c_ulong = drm_iowr::<u32>(0xaf);
const DRM_IOCTL_MODE_PAGE_FLIP: c_ulong = drm_iowr::<ModeCrtcPageFlip>(0xb0);
const DRM_IOCTL_MODE_CREATE_DUMB: c_ulong = drm_iowr::<ModeCreateDumb>(0xb2);
const DRM_IOCTL_MODE_MAP_DUMB: c_ulong = drm_iowr::<ModeMapDumb>(0xb3);
const DRM_IOCTL_MODE_DESTROY_DUMB: c_ulong = drm_iowr::<ModeDestroyDumb>(0xb4);
const DRM_IOCTL_MODE_GETPLANERESOURCES: c_ulong = drm_iowr::<ModePlaneResources>(0xb5);
const DRM_IOCTL_MODE_GETPLANE: c_ulong = drm_iowr::<ModeGetPlane>(0xb6);
const DRM_IOCTL_MODE_ADDFB2: c_ulong = drm_iowr::<ModeFbCmd2>(0xb8);
const DRM_IOCTL_MODE_GETPROPERTIES: c_ulong = drm_iowr::<ModeGetProperties>(0xb9);
const DRM_IOCTL_MODE_ATOMIC: c_ulong = drm_iowr::<ModeAtomic>(0xbc);

const DRM_MODE_CONNECTED: u32 = 1;
const DRM_MODE_TYPE_PREFERRED: u32 = 1 << 3;
const DRM_MODE_PAGE_FLIP_EVENT: u32 = 1;
const DRM_EVENT_FLIP_COMPLETE: u32 = 2;
const MAX_RESOURCES: u32 = 256;
const MAX_CONNECTOR_MODES: u32 = 256;
const MAX_CONNECTOR_ENCODERS: u32 = 64;
const MAX_PLANES: u32 = 256;
const MAX_PLANE_FORMATS: u32 = 256;
const MAX_PLANE_PROPERTIES: u32 = 64;
const MAX_PROPERTY_ENUMS: u32 = 64;
const MAX_FORMAT_MODIFIERS: u32 = 256;
const MAX_FORMAT_MODIFIER_BLOB_BYTES: u32 = 64 * 1024;
pub const MAX_FRAMEBUFFER_PLANES: usize = 4;
const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_OUTPUT_PIXELS: u64 = MAX_OUTPUT_BYTES / 8;
const FLIP_TIMEOUT_MS: i32 = 2_000;

const PROT_READ: i32 = 0x1;
const PROT_WRITE: i32 = 0x2;
const MAP_SHARED: i32 = 0x01;
const POLLIN: i16 = 0x0001;
const O_CLOEXEC: i32 = 0o2000000;
const DRM_MODE_OBJECT_PLANE: u32 = 0xeeee_eeee;
const DRM_MODE_PROP_ENUM: u32 = 1 << 3;
const DRM_MODE_PROP_BLOB: u32 = 1 << 4;
const DRM_MODE_FB_MODIFIERS: u32 = 1 << 1;
const DRM_CLIENT_CAP_ATOMIC: u64 = 3;
const DRM_CLOEXEC: u32 = 1;
const DRM_RDWR: u32 = 2;
const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    u32::from_le_bytes([a, b, c, d])
}

const DRM_FORMAT_XRGB8888: u32 = fourcc(b'X', b'R', b'2', b'4');
const DRM_FORMAT_ARGB8888: u32 = fourcc(b'A', b'R', b'2', b'4');
const DRM_FORMAT_XBGR8888: u32 = fourcc(b'X', b'B', b'2', b'4');
const DRM_FORMAT_ABGR8888: u32 = fourcc(b'A', b'B', b'2', b'4');
const DRM_FORMAT_RGB565: u32 = fourcc(b'R', b'G', b'1', b'6');
const DRM_FORMAT_BGR565: u32 = fourcc(b'B', b'G', b'1', b'6');
const DRM_FORMAT_NV12: u32 = fourcc(b'N', b'V', b'1', b'2');
const DRM_FORMAT_P010: u32 = fourcc(b'P', b'0', b'1', b'0');
const DRM_FORMAT_YUV420: u32 = fourcc(b'Y', b'U', b'1', b'2');
const DRM_FORMAT_YVU420: u32 = fourcc(b'Y', b'V', b'1', b'2');

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    kind: u32,
    name: [i8; 32],
}

#[repr(C)]
#[derive(Default)]
struct ModeCardResources {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ModeCrtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: ModeInfo,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModePlaneResources {
    plane_id_ptr: u64,
    count_planes: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetPlane {
    plane_id: u32,
    crtc_id: u32,
    fb_id: u32,
    possible_crtcs: u32,
    gamma_size: u32,
    count_format_types: u32,
    format_type_ptr: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetProperties {
    props_ptr: u64,
    prop_values_ptr: u64,
    count_props: u32,
    object_id: u32,
    object_type: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetProperty {
    values_ptr: u64,
    enum_blob_ptr: u64,
    prop_id: u32,
    flags: u32,
    name: [i8; 32],
    count_values: u32,
    count_enum_blobs: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModeSetClientCap {
    capability: u64,
    value: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeGemClose {
    handle: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModePrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

#[repr(C)]
#[derive(Default)]
struct ModeGetBlob {
    blob_id: u32,
    length: u32,
    data_ptr: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeFbCmd2 {
    fb_id: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    flags: u32,
    handles: [u32; MAX_FRAMEBUFFER_PLANES],
    pitches: [u32; MAX_FRAMEBUFFER_PLANES],
    offsets: [u32; MAX_FRAMEBUFFER_PLANES],
    modifier: [u64; MAX_FRAMEBUFFER_PLANES],
}

#[repr(C)]
#[derive(Default)]
struct ModeAtomic {
    flags: u32,
    count_objs: u32,
    objs_ptr: u64,
    count_props_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    reserved: u64,
    user_data: u64,
}

#[repr(C)]
#[derive(Clone, Default)]
struct ModePropertyEnum {
    value: u64,
    name: [i8; 32],
}

#[repr(C)]
#[derive(Default)]
struct ModeFbCmd {
    fb_id: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}

#[repr(C)]
#[derive(Default)]
struct ModeCrtcPageFlip {
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeCreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
#[derive(Default)]
struct ModeDestroyDumb {
    handle: u32,
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: c_ulong, ...) -> i32;
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> i32;
    fn poll(fds: *mut PollFd, count: usize, timeout: i32) -> i32;
    fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
}

#[derive(Debug)]
pub enum KmsError {
    Io(io::Error),
    InvalidInput(&'static str),
    NoUsableOutput,
    ResourceLimit,
    FlipTimedOut,
    UnexpectedFlipEvent,
}

impl std::fmt::Display for KmsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "DRM/KMS operation failed: {error}"),
            Self::InvalidInput(reason) => write!(formatter, "invalid frame: {reason}"),
            Self::NoUsableOutput => formatter.write_str("no connected usable DRM/KMS output"),
            Self::ResourceLimit => formatter.write_str("DRM/KMS output exceeds its memory limit"),
            Self::FlipTimedOut => formatter.write_str("DRM/KMS page flip timed out"),
            Self::UnexpectedFlipEvent => {
                formatter.write_str("received an unexpected DRM/KMS page-flip event")
            }
        }
    }
}

impl std::error::Error for KmsError {}

impl From<io::Error> for KmsError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The DRM plane class reported by the kernel's immutable `type` property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaneType {
    Primary,
    Cursor,
    Overlay,
    /// A kernel-reported type value unknown to this version of Feather.
    Unknown(u64),
}

/// Read-only plane capabilities for one plane compatible with a selected CRTC.
///
/// `formats` contains DRM fourcc codes. This does not report format modifiers,
/// importability, or whether a buffer can actually be scanned out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaneCapabilities {
    pub id: u32,
    pub plane_type: PlaneType,
    pub formats: Vec<u32>,
}

struct ScanoutBuffer {
    handle: u32,
    framebuffer_id: u32,
    pitch: u32,
    length: usize,
    mapping: NonNull<u8>,
}

struct ImportedFramebuffer {
    file: File,
    plane_id: u32,
    framebuffer_id: u32,
    handles: [u32; MAX_FRAMEBUFFER_PLANES],
    handle_count: usize,
    active: bool,
}

impl Drop for ImportedFramebuffer {
    fn drop(&mut self) {
        if self.active {
            return;
        }
        let fd = self.file.as_raw_fd();
        if self.framebuffer_id != 0 {
            let mut framebuffer_id = self.framebuffer_id;
            let _ = ioctl_struct(fd, DRM_IOCTL_MODE_RMFB, &mut framebuffer_id);
        }
        for handle in self.handles[..self.handle_count].iter().copied() {
            let mut close = ModeGemClose { handle, pad: 0 };
            let _ = ioctl_struct(fd, DRM_IOCTL_GEM_CLOSE, &mut close);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DirectPlaneLayout {
    stride: u32,
    offset: u32,
    modifier: u64,
}

#[derive(Default)]
struct AtomicPlaneProperties {
    fb_id: u32,
    crtc_id: u32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    crtc_x: u32,
    crtc_y: u32,
    crtc_w: u32,
    crtc_h: u32,
}

struct PreviousCrtc {
    state: ModeCrtc,
    connectors: Vec<u32>,
}

/// A single DRM/KMS output with two mapped, bounded XRGB8888 scanout buffers.
///
/// Opening the device acquires DRM master and changes the selected CRTC mode.
/// The previous mode is restored on drop when the kernel accepts the restore.
pub struct KmsOutput {
    file: File,
    crtc_id: u32,
    width: u32,
    height: u32,
    refresh_hz: u16,
    max_output_bytes: u64,
    buffers: Vec<ScanoutBuffer>,
    front: usize,
    previous_crtc: Option<PreviousCrtc>,
    mode_set: bool,
    master: bool,
    poisoned: bool,
    atomic_enabled: bool,
    direct_scanout: Option<ImportedFramebuffer>,
}

impl KmsOutput {
    /// Open the first connected output with a usable mode on `device_path`.
    ///
    /// This performs real DRM ioctls and requires the caller to have permission
    /// to open the card and become its DRM master.
    pub fn open(device_path: impl AsRef<Path>) -> Result<Self, KmsError> {
        Self::open_with_budget(device_path, crate::MAX_OUTPUT_MEMORY_BYTES)
    }

    /// Open with an aggregate cap for the two scanout buffers.
    pub fn open_with_budget(
        device_path: impl AsRef<Path>,
        max_output_bytes: u64,
    ) -> Result<Self, KmsError> {
        if !(8..=MAX_OUTPUT_BYTES).contains(&max_output_bytes)
            || max_output_bytes > crate::MAX_OUTPUT_MEMORY_BYTES
        {
            return Err(KmsError::InvalidInput(
                "scanout memory budget must be between 8 bytes and 24 MiB",
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_CLOEXEC)
            .open(device_path)?;
        ioctl_noarg(file.as_raw_fd(), DRM_IOCTL_SET_MASTER)?;
        let mut output = Self {
            file,
            crtc_id: 0,
            width: 0,
            height: 0,
            refresh_hz: 60,
            max_output_bytes,
            buffers: Vec::with_capacity(2),
            front: 0,
            previous_crtc: None,
            mode_set: false,
            master: true,
            poisoned: false,
            atomic_enabled: false,
            direct_scanout: None,
        };
        output.initialize()?;
        Ok(output)
    }

    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub const fn refresh_hz(&self) -> u16 {
        self.refresh_hz
    }

    pub fn memory_bytes(&self) -> u64 {
        self.buffers.iter().map(|buffer| buffer.length as u64).sum()
    }

    /// Whether a DMA-BUF framebuffer currently replaces the composited scanout.
    pub fn direct_scanout_active(&self) -> bool {
        self.direct_scanout.is_some()
    }

    /// Import and fullscreen-scan out DMA-BUF planes on the compatible primary plane.
    ///
    /// Each tuple is `(borrowed_fd, stride, offset, modifier)`. A `false` result
    /// means direct scanout is unsupported for this frame and the caller should
    /// use the ordinary composited `present_*` path. Invalid layouts return an
    /// error. This method does not change the mode or CRTC routing.
    pub fn commit_fullscreen_direct_scanout(
        &mut self,
        width: u32,
        height: u32,
        format: u32,
        planes: &[(BorrowedFd<'_>, u32, u32, u64)],
    ) -> Result<bool, KmsError> {
        if self.poisoned {
            return Err(KmsError::InvalidInput(
                "output is unusable after an incomplete page flip",
            ));
        }
        if !is_fullscreen_frame(width, height, self.width, self.height) {
            return Ok(false);
        }
        if planes.is_empty() || planes.len() > MAX_FRAMEBUFFER_PLANES {
            return Err(KmsError::InvalidInput(
                "DMA-BUF plane count is outside the supported range",
            ));
        }
        let mut layouts: [DirectPlaneLayout; MAX_FRAMEBUFFER_PLANES] = Default::default();
        for (index, (fd, stride, offset, modifier)) in planes.iter().enumerate() {
            if fd.as_raw_fd() < 0 {
                return Err(KmsError::InvalidInput("DMA-BUF fd is invalid"));
            }
            layouts[index] = DirectPlaneLayout {
                stride: *stride,
                offset: *offset,
                modifier: *modifier,
            };
        }
        let valid_layouts = &layouts[..planes.len()];
        validate_direct_scanout_layout(
            width,
            height,
            format,
            valid_layouts,
            self.max_output_bytes,
        )?;

        let fd = self.file.as_raw_fd();
        let resources = get_resources(fd)?;
        let Some(crtc_index) = resources.crtc_ids.iter().position(|id| *id == self.crtc_id) else {
            return Err(KmsError::NoUsableOutput);
        };
        let planes_on_crtc = discover_planes(fd, crtc_index)?;
        let Some(plane_id) = select_primary_plane(&planes_on_crtc, format) else {
            return Ok(false);
        };
        if !plane_supports_format_modifier(fd, plane_id, format, layouts[0].modifier)? {
            return Ok(false);
        }
        let Some(atomic_properties) = get_atomic_plane_properties(fd, plane_id)? else {
            return Ok(false);
        };
        self.enable_atomic_client_capability()?;

        let mut imported =
            import_dma_buf_framebuffer(&self.file, plane_id, width, height, format, planes)?;
        atomic_plane_commit(
            fd,
            plane_id,
            &atomic_properties,
            self.crtc_id,
            imported.framebuffer_id,
            width,
            height,
        )?;
        imported.active = true;
        if let Some(current) = self.direct_scanout.as_mut() {
            current.active = false;
        }
        self.direct_scanout = Some(imported);
        Ok(true)
    }

    /// Stop direct scanout by atomically restoring the current composited buffer.
    ///
    /// This leaves the CRTC and mode intact, so normal page-flip presentation can
    /// continue immediately. If the atomic restore fails, the imported
    /// framebuffer remains retained until a later successful restore or fd close.
    pub fn restore_composited_scanout(&mut self) -> Result<(), KmsError> {
        let Some(imported) = self.direct_scanout.as_ref() else {
            return Ok(());
        };
        let Some(properties) =
            get_atomic_plane_properties(self.file.as_raw_fd(), imported.plane_id)?
        else {
            return Err(KmsError::NoUsableOutput);
        };
        let framebuffer_id = self.buffers[self.front].framebuffer_id;
        atomic_plane_commit(
            self.file.as_raw_fd(),
            imported.plane_id,
            &properties,
            self.crtc_id,
            framebuffer_id,
            self.width,
            self.height,
        )?;
        if let Some(imported) = self.direct_scanout.as_mut() {
            imported.active = false;
        }
        self.direct_scanout = None;
        Ok(())
    }

    /// Copy one complete native XRGB8888 frame and wait for its vblank flip.
    ///
    /// Pixel values use `0x00RRGGBB`; the method writes the little-endian DRM
    /// XRGB8888 byte representation and honors the kernel-provided row pitch.
    pub fn present_xrgb8888(&mut self, pixels: &[u32]) -> Result<(), KmsError> {
        if self.poisoned {
            return Err(KmsError::InvalidInput(
                "output is unusable after an incomplete page flip",
            ));
        }
        let expected =
            frame_pixel_count_with_budget(self.width, self.height, self.max_output_bytes)?;
        if pixels.len() != expected {
            return Err(KmsError::InvalidInput(
                "pixel count must exactly match output dimensions",
            ));
        }
        self.restore_composited_scanout()?;
        let back = 1 - self.front;
        let buffer = &mut self.buffers[back];
        let visible_row_bytes =
            usize::try_from(u64::from(self.width) * 4).map_err(|_| KmsError::ResourceLimit)?;
        if usize::try_from(buffer.pitch).map_err(|_| KmsError::ResourceLimit)? < visible_row_bytes {
            return Err(KmsError::InvalidInput("DRM row pitch is too short"));
        }

        for y in 0..self.height as usize {
            let source_start = y * self.width as usize;
            let row_start = y
                .checked_mul(buffer.pitch as usize)
                .ok_or(KmsError::ResourceLimit)?;
            // The mapping is at least pitch * height bytes and pitch was
            // checked to contain every visible row when the buffer was made.
            #[cfg(target_endian = "little")]
            unsafe {
                let source = std::slice::from_raw_parts(
                    pixels.as_ptr().add(source_start).cast::<u8>(),
                    visible_row_bytes,
                );
                let destination = std::slice::from_raw_parts_mut(
                    buffer.mapping.as_ptr().add(row_start),
                    visible_row_bytes,
                );
                destination.copy_from_slice(source);
            }
            #[cfg(target_endian = "big")]
            for x in 0..self.width as usize {
                let offset = row_start + x * 4;
                let bytes = pixels[source_start + x].to_le_bytes();
                unsafe {
                    ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.mapping.as_ptr().add(offset), 4)
                };
            }
        }

        self.flip_buffer(back)
    }

    /// Convert RGBA compositor pixels directly into the back scanout buffer.
    pub fn present_rgba8888(&mut self, pixels: &[Color]) -> Result<(), KmsError> {
        if self.poisoned {
            return Err(KmsError::InvalidInput(
                "output is unusable after an incomplete page flip",
            ));
        }
        let expected =
            frame_pixel_count_with_budget(self.width, self.height, self.max_output_bytes)?;
        if pixels.len() != expected {
            return Err(KmsError::InvalidInput(
                "pixel count must exactly match output dimensions",
            ));
        }
        self.restore_composited_scanout()?;
        let back = 1 - self.front;
        let buffer = &mut self.buffers[back];
        let row_bytes =
            usize::try_from(u64::from(self.width) * 4).map_err(|_| KmsError::ResourceLimit)?;
        if usize::try_from(buffer.pitch).map_err(|_| KmsError::ResourceLimit)? < row_bytes {
            return Err(KmsError::InvalidInput("DRM row pitch is too short"));
        }
        for y in 0..self.height as usize {
            let source_start = y * self.width as usize;
            let row_start = y
                .checked_mul(buffer.pitch as usize)
                .ok_or(KmsError::ResourceLimit)?;
            for x in 0..self.width as usize {
                let color = pixels[source_start + x];
                let pixel =
                    (u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b);
                let bytes = pixel.to_le_bytes();
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        buffer.mapping.as_ptr().add(row_start + x * 4),
                        4,
                    );
                }
            }
        }
        self.flip_buffer(back)
    }

    fn flip_buffer(&mut self, back: usize) -> Result<(), KmsError> {
        let buffer = &self.buffers[back];
        let mut flip = ModeCrtcPageFlip {
            crtc_id: self.crtc_id,
            fb_id: buffer.framebuffer_id,
            flags: DRM_MODE_PAGE_FLIP_EVENT,
            reserved: 0,
            user_data: 1,
        };
        ioctl_struct(self.file.as_raw_fd(), DRM_IOCTL_MODE_PAGE_FLIP, &mut flip)?;
        if let Err(error) = wait_for_flip(self.file.as_raw_fd()) {
            self.poisoned = true;
            return Err(error);
        }
        self.front = back;
        Ok(())
    }

    fn enable_atomic_client_capability(&mut self) -> Result<(), KmsError> {
        if self.atomic_enabled {
            return Ok(());
        }
        let mut capability = ModeSetClientCap {
            capability: DRM_CLIENT_CAP_ATOMIC,
            value: 1,
        };
        ioctl_struct(
            self.file.as_raw_fd(),
            DRM_IOCTL_SET_CLIENT_CAP,
            &mut capability,
        )?;
        self.atomic_enabled = true;
        Ok(())
    }

    fn initialize(&mut self) -> Result<(), KmsError> {
        let resources = get_resources(self.file.as_raw_fd())?;
        let mut selected = None;
        for &connector_id in &resources.connector_ids {
            let connector = get_connector(self.file.as_raw_fd(), connector_id)?;
            if connector.info.connection != DRM_MODE_CONNECTED {
                continue;
            }
            let Some(mode) = usable_mode(&connector.modes) else {
                continue;
            };
            let Some((crtc_id, _)) = find_compatible_crtc(
                self.file.as_raw_fd(),
                &resources.crtc_ids,
                &connector.encoder_ids,
            )?
            else {
                continue;
            };
            let width = u32::from(mode.hdisplay);
            let height = u32::from(mode.vdisplay);
            if frame_pixel_count_with_budget(width, height, self.max_output_bytes).is_err() {
                continue;
            }
            selected = Some((connector_id, crtc_id, width, height, mode));
            break;
        }
        let Some((connector_id, crtc_id, width, height, mode)) = selected else {
            return Err(KmsError::NoUsableOutput);
        };

        let old_state = get_crtc(self.file.as_raw_fd(), crtc_id)?;
        let old_connectors = if old_state.mode_valid != 0 {
            active_connectors_for_crtc(self.file.as_raw_fd(), &resources.connector_ids, crtc_id)?
        } else {
            Vec::new()
        };
        if old_state.mode_valid != 0 && old_connectors.is_empty() {
            return Err(KmsError::NoUsableOutput);
        }
        self.previous_crtc = Some(PreviousCrtc {
            state: old_state,
            connectors: old_connectors,
        });
        self.crtc_id = crtc_id;
        self.width = width;
        self.height = height;
        self.refresh_hz = if mode.vrefresh == 0 {
            60
        } else {
            mode.vrefresh.clamp(1, 240) as u16
        };

        let per_buffer_limit = self.max_output_bytes / 2;
        self.buffers.push(create_scanout_buffer(
            self.file.as_raw_fd(),
            width,
            height,
            per_buffer_limit,
        )?);
        self.buffers.push(create_scanout_buffer(
            self.file.as_raw_fd(),
            width,
            height,
            per_buffer_limit,
        )?);
        for buffer in &self.buffers {
            // New scanout memory is initialized before it can be displayed.
            unsafe { ptr::write_bytes(buffer.mapping.as_ptr(), 0, buffer.length) };
        }

        let connector_ids = [connector_id];
        let mut initial_mode = ModeCrtc {
            set_connectors_ptr: slice_ptr(&connector_ids),
            count_connectors: 1,
            crtc_id,
            fb_id: self.buffers[0].framebuffer_id,
            x: 0,
            y: 0,
            gamma_size: 0,
            mode_valid: 1,
            mode,
        };
        ioctl_struct(
            self.file.as_raw_fd(),
            DRM_IOCTL_MODE_SETCRTC,
            &mut initial_mode,
        )?;
        self.mode_set = true;
        Ok(())
    }
}

impl KmsOutput {
    /// Discover compatible DRM planes without taking DRM master or changing modes.
    ///
    /// The caller supplies the CRTC ID (for example, the CRTC selected by a
    /// separate output-discovery step). Only planes with a readable DRM `type`
    /// property are returned. This is capability discovery only; it does not
    /// import DMA-BUFs or implement direct scanout.
    pub fn discover_plane_capabilities(
        device_path: impl AsRef<Path>,
        crtc_id: u32,
    ) -> Result<Vec<PlaneCapabilities>, KmsError> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_CLOEXEC)
            .open(device_path)?;
        let resources = get_resources(file.as_raw_fd())?;
        let Some(crtc_index) = resources.crtc_ids.iter().position(|id| *id == crtc_id) else {
            return Err(KmsError::InvalidInput(
                "selected CRTC is not present on this DRM device",
            ));
        };
        discover_planes(file.as_raw_fd(), crtc_index)
    }
}

impl Drop for KmsOutput {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        if self.direct_scanout.is_some() {
            if let Err(error) = self.restore_composited_scanout() {
                eprintln!("Feather could not restore composited scanout: {error}");
            }
        }
        let restored = if self.mode_set {
            match self.restore_previous_crtc() {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("Feather could not restore the previous CRTC mode: {error}");
                    false
                }
            }
        } else {
            true
        };

        for buffer in self.buffers.drain(..) {
            // If KMS could not restore the old route, leave DRM objects to be
            // reclaimed when the master fd closes rather than remove a buffer
            // that may still be scanned out.
            if restored && buffer.framebuffer_id != 0 {
                let mut framebuffer_id = buffer.framebuffer_id;
                let _ = ioctl_struct(fd, DRM_IOCTL_MODE_RMFB, &mut framebuffer_id);
            }
            unsafe {
                munmap(buffer.mapping.as_ptr().cast(), buffer.length);
            }
            if restored && buffer.handle != 0 {
                let mut destroy = ModeDestroyDumb {
                    handle: buffer.handle,
                };
                let _ = ioctl_struct(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &mut destroy);
            }
        }
        if self.master {
            let _ = ioctl_noarg(fd, DRM_IOCTL_DROP_MASTER);
            self.master = false;
        }
    }
}

impl KmsOutput {
    fn restore_previous_crtc(&self) -> Result<(), KmsError> {
        let previous = self
            .previous_crtc
            .as_ref()
            .ok_or(KmsError::NoUsableOutput)?;
        let state = previous.state;
        let mut restore = ModeCrtc {
            set_connectors_ptr: slice_ptr(&previous.connectors),
            count_connectors: previous.connectors.len() as u32,
            crtc_id: state.crtc_id,
            fb_id: state.fb_id,
            x: state.x,
            y: state.y,
            gamma_size: 0,
            mode_valid: state.mode_valid,
            mode: state.mode,
        };
        ioctl_struct(self.file.as_raw_fd(), DRM_IOCTL_MODE_SETCRTC, &mut restore)?;
        Ok(())
    }
}

struct ConnectorInfo {
    info: ModeGetConnector,
    modes: Vec<ModeInfo>,
    encoder_ids: Vec<u32>,
}

fn get_resources(fd: i32) -> Result<Resources, KmsError> {
    let mut query = ModeCardResources::default();
    ioctl_struct(fd, DRM_IOCTL_MODE_GETRESOURCES, &mut query)?;
    for count in [
        query.count_crtcs,
        query.count_connectors,
        query.count_encoders,
    ] {
        if count > MAX_RESOURCES {
            return Err(KmsError::ResourceLimit);
        }
    }
    let mut crtc_ids = try_filled_vec(query.count_crtcs as usize, 0u32)?;
    let mut connector_ids = try_filled_vec(query.count_connectors as usize, 0u32)?;
    let mut encoder_ids = try_filled_vec(query.count_encoders as usize, 0u32)?;
    query.crtc_id_ptr = slice_ptr(&crtc_ids);
    query.connector_id_ptr = slice_ptr(&connector_ids);
    query.encoder_id_ptr = slice_ptr(&encoder_ids);
    ioctl_struct(fd, DRM_IOCTL_MODE_GETRESOURCES, &mut query)?;
    if query.count_crtcs as usize > crtc_ids.len()
        || query.count_connectors as usize > connector_ids.len()
        || query.count_encoders as usize > encoder_ids.len()
    {
        return Err(KmsError::ResourceLimit);
    }
    crtc_ids.truncate(query.count_crtcs as usize);
    connector_ids.truncate(query.count_connectors as usize);
    encoder_ids.truncate(query.count_encoders as usize);
    Ok(Resources {
        crtc_ids,
        connector_ids,
    })
}

struct Resources {
    crtc_ids: Vec<u32>,
    connector_ids: Vec<u32>,
}

fn discover_planes(fd: i32, crtc_index: usize) -> Result<Vec<PlaneCapabilities>, KmsError> {
    let mut query = ModePlaneResources::default();
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPLANERESOURCES, &mut query)?;
    validate_count(query.count_planes, MAX_PLANES)?;
    let mut plane_ids = try_filled_vec(query.count_planes as usize, 0u32)?;
    query.plane_id_ptr = slice_ptr(&plane_ids);
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPLANERESOURCES, &mut query)?;
    if query.count_planes as usize > plane_ids.len() {
        return Err(KmsError::ResourceLimit);
    }
    plane_ids.truncate(query.count_planes as usize);

    let mut capabilities = Vec::new();
    capabilities
        .try_reserve_exact(plane_ids.len())
        .map_err(|_| KmsError::ResourceLimit)?;
    for plane_id in plane_ids {
        let mut plane = ModeGetPlane {
            plane_id,
            ..ModeGetPlane::default()
        };
        ioctl_struct(fd, DRM_IOCTL_MODE_GETPLANE, &mut plane)?;
        if !plane_supports_crtc(plane.possible_crtcs, crtc_index) {
            continue;
        }

        validate_count(plane.count_format_types, MAX_PLANE_FORMATS)?;
        let mut formats = try_filled_vec(plane.count_format_types as usize, 0u32)?;
        plane.format_type_ptr = slice_ptr(&formats);
        ioctl_struct(fd, DRM_IOCTL_MODE_GETPLANE, &mut plane)?;
        if plane.count_format_types as usize > formats.len() {
            return Err(KmsError::ResourceLimit);
        }
        formats.truncate(plane.count_format_types as usize);
        let Some(plane_type) = get_plane_type(fd, plane_id)? else {
            continue;
        };
        capabilities.push(PlaneCapabilities {
            id: plane_id,
            plane_type,
            formats,
        });
    }
    Ok(capabilities)
}

fn get_plane_type(fd: i32, plane_id: u32) -> Result<Option<PlaneType>, KmsError> {
    for (property_id, value) in get_object_property_values(fd, plane_id, DRM_MODE_OBJECT_PLANE)? {
        let mut property = get_property(fd, property_id)?;
        if !property_name_is_type(&property.name) || property.flags & DRM_MODE_PROP_ENUM == 0 {
            continue;
        }
        validate_count(property.count_enum_blobs, MAX_PROPERTY_ENUMS)?;
        validate_count(property.count_values, MAX_PROPERTY_ENUMS)?;
        let mut enums = try_filled_vec(
            property.count_enum_blobs as usize,
            ModePropertyEnum::default(),
        )?;
        // The second GETPROPERTY call also copies enum values when
        // count_values is nonzero; give the kernel storage for both outputs.
        let values = try_filled_vec(property.count_values as usize, 0u64)?;
        property.enum_blob_ptr = slice_ptr(&enums);
        property.values_ptr = slice_ptr(&values);
        ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPERTY, &mut property)?;
        if property.count_enum_blobs as usize > enums.len()
            || property.count_values as usize > values.len()
        {
            return Err(KmsError::ResourceLimit);
        }
        enums.truncate(property.count_enum_blobs as usize);
        return Ok(Some(
            enums
                .iter()
                .find(|entry| entry.value == value)
                .map_or(PlaneType::Unknown(value), |entry| {
                    decode_plane_type(&entry.name, value)
                }),
        ));
    }
    Ok(None)
}

fn get_object_property_values(
    fd: i32,
    object_id: u32,
    object_type: u32,
) -> Result<Vec<(u32, u64)>, KmsError> {
    let mut query = ModeGetProperties {
        object_id,
        object_type,
        ..ModeGetProperties::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPERTIES, &mut query)?;
    validate_count(query.count_props, MAX_PLANE_PROPERTIES)?;
    let mut property_ids = try_filled_vec(query.count_props as usize, 0u32)?;
    let mut property_values = try_filled_vec(query.count_props as usize, 0u64)?;
    query.props_ptr = slice_ptr(&property_ids);
    query.prop_values_ptr = slice_ptr(&property_values);
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPERTIES, &mut query)?;
    if query.count_props as usize > property_ids.len() {
        return Err(KmsError::ResourceLimit);
    }
    property_ids.truncate(query.count_props as usize);
    property_values.truncate(query.count_props as usize);
    let mut result = Vec::new();
    result
        .try_reserve_exact(property_ids.len())
        .map_err(|_| KmsError::ResourceLimit)?;
    result.extend(property_ids.into_iter().zip(property_values));
    Ok(result)
}

fn get_property(fd: i32, property_id: u32) -> Result<ModeGetProperty, KmsError> {
    let mut property = ModeGetProperty {
        prop_id: property_id,
        ..ModeGetProperty::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPERTY, &mut property)?;
    Ok(property)
}

fn try_filled_vec<T: Clone>(count: usize, value: T) -> Result<Vec<T>, KmsError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(count)
        .map_err(|_| KmsError::ResourceLimit)?;
    result.resize(count, value);
    Ok(result)
}

fn validate_count(count: u32, maximum: u32) -> Result<(), KmsError> {
    if count > maximum {
        Err(KmsError::ResourceLimit)
    } else {
        Ok(())
    }
}

fn plane_supports_crtc(possible_crtcs: u32, crtc_index: usize) -> bool {
    crtc_index < u32::BITS as usize && possible_crtcs & (1u32 << crtc_index) != 0
}

fn property_name_is_type(name: &[i8; 32]) -> bool {
    c_name_bytes(name) == b"type"
}

fn decode_plane_type(name: &[i8; 32], value: u64) -> PlaneType {
    match c_name_bytes(name) {
        b"Primary" => PlaneType::Primary,
        b"Cursor" => PlaneType::Cursor,
        b"Overlay" => PlaneType::Overlay,
        _ => PlaneType::Unknown(value),
    }
}

fn c_name_bytes(name: &[i8; 32]) -> &[u8] {
    let bytes = unsafe { std::slice::from_raw_parts(name.as_ptr().cast::<u8>(), name.len()) };
    let length = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    &bytes[..length]
}

fn select_primary_plane(planes: &[PlaneCapabilities], format: u32) -> Option<u32> {
    planes
        .iter()
        .find(|plane| plane.plane_type == PlaneType::Primary && plane.formats.contains(&format))
        .map(|plane| plane.id)
}

fn is_fullscreen_frame(width: u32, height: u32, output_width: u32, output_height: u32) -> bool {
    width == output_width && height == output_height
}

fn format_plane_count(format: u32) -> Option<usize> {
    match format {
        DRM_FORMAT_XRGB8888 | DRM_FORMAT_ARGB8888 | DRM_FORMAT_XBGR8888 | DRM_FORMAT_ABGR8888
        | DRM_FORMAT_RGB565 | DRM_FORMAT_BGR565 => Some(1),
        DRM_FORMAT_NV12 | DRM_FORMAT_P010 => Some(2),
        DRM_FORMAT_YUV420 | DRM_FORMAT_YVU420 => Some(3),
        _ => None,
    }
}

fn format_plane_geometry(
    format: u32,
    width: u32,
    height: u32,
    plane_index: usize,
) -> Option<(u64, u64)> {
    let width = u64::from(width);
    let height = u64::from(height);
    match (format, plane_index) {
        (
            DRM_FORMAT_XRGB8888 | DRM_FORMAT_ARGB8888 | DRM_FORMAT_XBGR8888 | DRM_FORMAT_ABGR8888,
            0,
        ) => Some((width.checked_mul(4)?, height)),
        (DRM_FORMAT_RGB565 | DRM_FORMAT_BGR565, 0) => Some((width.checked_mul(2)?, height)),
        (DRM_FORMAT_NV12, 0) if width % 2 == 0 && height % 2 == 0 => Some((width, height)),
        (DRM_FORMAT_NV12, 1) if width % 2 == 0 && height % 2 == 0 => Some((width, height / 2)),
        (DRM_FORMAT_P010, 0) if width % 2 == 0 && height % 2 == 0 => {
            Some((width.checked_mul(2)?, height))
        }
        (DRM_FORMAT_P010, 1) if width % 2 == 0 && height % 2 == 0 => {
            Some((width.checked_mul(2)?, height / 2))
        }
        (DRM_FORMAT_YUV420 | DRM_FORMAT_YVU420, 0) if width % 2 == 0 && height % 2 == 0 => {
            Some((width, height))
        }
        (DRM_FORMAT_YUV420 | DRM_FORMAT_YVU420, 1 | 2) if width % 2 == 0 && height % 2 == 0 => {
            Some((width / 2, height / 2))
        }
        _ => None,
    }
}

fn validate_direct_scanout_layout(
    width: u32,
    height: u32,
    format: u32,
    planes: &[DirectPlaneLayout],
    max_bytes: u64,
) -> Result<(), KmsError> {
    if width == 0 || height == 0 || planes.is_empty() || planes.len() > MAX_FRAMEBUFFER_PLANES {
        return Err(KmsError::InvalidInput(
            "DMA-BUF dimensions or plane count are invalid",
        ));
    }
    frame_pixel_count_with_budget(width, height, max_bytes)?;
    let expected_planes = format_plane_count(format).ok_or(KmsError::InvalidInput(
        "DMA-BUF pixel format is unsupported",
    ))?;
    if planes.len() != expected_planes {
        return Err(KmsError::InvalidInput(
            "DMA-BUF plane count does not match its pixel format",
        ));
    }
    let modifier = planes[0].modifier;
    if modifier == DRM_FORMAT_MOD_INVALID || planes.iter().any(|plane| plane.modifier != modifier) {
        return Err(KmsError::InvalidInput(
            "DMA-BUF planes must use one explicit modifier",
        ));
    }
    let mut total_size = 0u64;
    for (index, plane) in planes.iter().enumerate() {
        let (minimum_stride, rows) = format_plane_geometry(format, width, height, index).ok_or(
            KmsError::InvalidInput("DMA-BUF plane layout is unsupported"),
        )?;
        if u64::from(plane.stride) < minimum_stride {
            return Err(KmsError::InvalidInput(
                "DMA-BUF plane stride is shorter than its visible row",
            ));
        }
        let plane_size = u64::from(plane.stride)
            .checked_mul(rows)
            .ok_or(KmsError::ResourceLimit)?;
        let extent = u64::from(plane.offset)
            .checked_add(plane_size)
            .ok_or(KmsError::ResourceLimit)?;
        if extent > max_bytes {
            return Err(KmsError::ResourceLimit);
        }
        total_size = total_size
            .checked_add(plane_size)
            .ok_or(KmsError::ResourceLimit)?;
    }
    if total_size > max_bytes {
        return Err(KmsError::ResourceLimit);
    }
    Ok(())
}

fn get_atomic_plane_properties(
    fd: i32,
    plane_id: u32,
) -> Result<Option<AtomicPlaneProperties>, KmsError> {
    let mut properties = AtomicPlaneProperties::default();
    for (property_id, _) in get_object_property_values(fd, plane_id, DRM_MODE_OBJECT_PLANE)? {
        let property = get_property(fd, property_id)?;
        let slot = match c_name_bytes(&property.name) {
            b"FB_ID" => &mut properties.fb_id,
            b"CRTC_ID" => &mut properties.crtc_id,
            b"SRC_X" => &mut properties.src_x,
            b"SRC_Y" => &mut properties.src_y,
            b"SRC_W" => &mut properties.src_w,
            b"SRC_H" => &mut properties.src_h,
            b"CRTC_X" => &mut properties.crtc_x,
            b"CRTC_Y" => &mut properties.crtc_y,
            b"CRTC_W" => &mut properties.crtc_w,
            b"CRTC_H" => &mut properties.crtc_h,
            _ => continue,
        };
        *slot = property_id;
    }
    let required = [
        properties.fb_id,
        properties.crtc_id,
        properties.src_x,
        properties.src_y,
        properties.src_w,
        properties.src_h,
        properties.crtc_x,
        properties.crtc_y,
        properties.crtc_w,
        properties.crtc_h,
    ];
    if required.contains(&0) {
        Ok(None)
    } else {
        Ok(Some(properties))
    }
}

fn plane_supports_format_modifier(
    fd: i32,
    plane_id: u32,
    format: u32,
    modifier: u64,
) -> Result<bool, KmsError> {
    for (property_id, value) in get_object_property_values(fd, plane_id, DRM_MODE_OBJECT_PLANE)? {
        let property = get_property(fd, property_id)?;
        if c_name_bytes(&property.name) != b"IN_FORMATS" || property.flags & DRM_MODE_PROP_BLOB == 0
        {
            continue;
        }
        let Ok(blob_id) = u32::try_from(value) else {
            return Ok(false);
        };
        if blob_id == 0 {
            return Ok(false);
        }
        let blob = get_property_blob(fd, blob_id)?;
        return format_modifier_blob_supports(&blob, format, modifier);
    }
    Ok(false)
}

fn get_property_blob(fd: i32, blob_id: u32) -> Result<Vec<u8>, KmsError> {
    let mut blob = ModeGetBlob {
        blob_id,
        ..ModeGetBlob::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPBLOB, &mut blob)?;
    validate_count(blob.length, MAX_FORMAT_MODIFIER_BLOB_BYTES)?;
    let mut data = try_filled_vec(blob.length as usize, 0u8)?;
    blob.data_ptr = slice_ptr(&data);
    ioctl_struct(fd, DRM_IOCTL_MODE_GETPROPBLOB, &mut blob)?;
    if blob.length as usize > data.len() {
        return Err(KmsError::ResourceLimit);
    }
    data.truncate(blob.length as usize);
    Ok(data)
}

fn format_modifier_blob_supports(
    data: &[u8],
    format: u32,
    modifier: u64,
) -> Result<bool, KmsError> {
    if data.len() < 24 {
        return Err(KmsError::InvalidInput(
            "DRM plane modifier blob is truncated",
        ));
    }
    let version = read_u32_ne(data, 0).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    let flags = read_u32_ne(data, 4).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    let count_formats = read_u32_ne(data, 8).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    let formats_offset = read_u32_ne(data, 12).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    let count_modifiers = read_u32_ne(data, 16).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    let modifiers_offset = read_u32_ne(data, 20).ok_or(KmsError::InvalidInput(
        "DRM plane modifier blob is malformed",
    ))?;
    if version != 1 || flags != 0 {
        return Ok(false);
    }
    validate_count(count_formats, MAX_PLANE_FORMATS)?;
    validate_count(count_modifiers, MAX_FORMAT_MODIFIERS)?;
    let formats_range = checked_blob_range(formats_offset, count_formats, 4, data.len())?;
    let modifiers_range = checked_blob_range(modifiers_offset, count_modifiers, 24, data.len())?;
    if formats_range.start < 24
        || modifiers_range.start < 24
        || ranges_overlap(&formats_range, &modifiers_range)
    {
        return Err(KmsError::InvalidInput(
            "DRM plane modifier blob sections overlap",
        ));
    }
    for entry in modifiers_range.step_by(24) {
        let mask = read_u64_ne(data, entry).ok_or(KmsError::InvalidInput(
            "DRM plane modifier blob is malformed",
        ))?;
        let offset = read_u32_ne(data, entry + 8).ok_or(KmsError::InvalidInput(
            "DRM plane modifier blob is malformed",
        ))?;
        let pad = read_u32_ne(data, entry + 12).ok_or(KmsError::InvalidInput(
            "DRM plane modifier blob is malformed",
        ))?;
        let entry_modifier = read_u64_ne(data, entry + 16).ok_or(KmsError::InvalidInput(
            "DRM plane modifier blob is malformed",
        ))?;
        if pad != 0 || entry_modifier != modifier {
            continue;
        }
        for bit in 0..64u32 {
            if mask & (1u64 << bit) == 0 {
                continue;
            }
            let Some(format_index) = offset.checked_add(bit) else {
                continue;
            };
            if format_index >= count_formats {
                return Err(KmsError::InvalidInput(
                    "DRM plane modifier format mask is out of range",
                ));
            }
            let format_offset = formats_range.start + format_index as usize * 4;
            if read_u32_ne(data, format_offset) == Some(format) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn checked_blob_range(
    offset: u32,
    count: u32,
    element_size: usize,
    data_len: usize,
) -> Result<std::ops::Range<usize>, KmsError> {
    let start = usize::try_from(offset).map_err(|_| KmsError::ResourceLimit)?;
    let bytes = (count as usize)
        .checked_mul(element_size)
        .ok_or(KmsError::ResourceLimit)?;
    let end = start.checked_add(bytes).ok_or(KmsError::ResourceLimit)?;
    if start % element_size.min(8) != 0 || end > data_len {
        return Err(KmsError::InvalidInput(
            "DRM plane modifier blob offsets are invalid",
        ));
    }
    Ok(start..end)
}

fn ranges_overlap(left: &std::ops::Range<usize>, right: &std::ops::Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

fn read_u32_ne(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_ne_bytes(data.get(offset..end)?.try_into().ok()?))
}

fn read_u64_ne(data: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    Some(u64::from_ne_bytes(data.get(offset..end)?.try_into().ok()?))
}

fn atomic_plane_commit(
    fd: i32,
    plane_id: u32,
    properties: &AtomicPlaneProperties,
    crtc_id: u32,
    framebuffer_id: u32,
    width: u32,
    height: u32,
) -> Result<(), KmsError> {
    let objects = [plane_id];
    let property_counts = [10u32];
    let property_ids = [
        properties.fb_id,
        properties.crtc_id,
        properties.src_x,
        properties.src_y,
        properties.src_w,
        properties.src_h,
        properties.crtc_x,
        properties.crtc_y,
        properties.crtc_w,
        properties.crtc_h,
    ];
    let values = [
        u64::from(framebuffer_id),
        u64::from(crtc_id),
        0,
        0,
        u64::from(width) << 16,
        u64::from(height) << 16,
        0,
        0,
        u64::from(width),
        u64::from(height),
    ];
    let mut atomic = ModeAtomic {
        count_objs: 1,
        objs_ptr: slice_ptr(&objects),
        count_props_ptr: slice_ptr(&property_counts),
        props_ptr: slice_ptr(&property_ids),
        prop_values_ptr: slice_ptr(&values),
        ..ModeAtomic::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_ATOMIC, &mut atomic)?;
    Ok(())
}

fn import_dma_buf_framebuffer(
    file: &File,
    plane_id: u32,
    width: u32,
    height: u32,
    format: u32,
    planes: &[(BorrowedFd<'_>, u32, u32, u64)],
) -> Result<ImportedFramebuffer, KmsError> {
    let mut imported = ImportedFramebuffer {
        file: file.try_clone()?,
        plane_id,
        framebuffer_id: 0,
        handles: [0; MAX_FRAMEBUFFER_PLANES],
        handle_count: 0,
        active: false,
    };
    let mut framebuffer = ModeFbCmd2 {
        width,
        height,
        pixel_format: format,
        flags: DRM_MODE_FB_MODIFIERS,
        ..ModeFbCmd2::default()
    };
    for (index, (buffer_fd, stride, offset, modifier)) in planes.iter().enumerate() {
        let mut prime = ModePrimeHandle {
            flags: DRM_CLOEXEC | DRM_RDWR,
            fd: buffer_fd.as_raw_fd(),
            ..ModePrimeHandle::default()
        };
        ioctl_struct(
            imported.file.as_raw_fd(),
            DRM_IOCTL_PRIME_FD_TO_HANDLE,
            &mut prime,
        )?;
        if prime.handle == 0 {
            return Err(KmsError::InvalidInput(
                "DRM returned an invalid DMA-BUF handle",
            ));
        }
        if !imported.handles[..imported.handle_count].contains(&prime.handle) {
            imported.handles[imported.handle_count] = prime.handle;
            imported.handle_count += 1;
        }
        framebuffer.handles[index] = prime.handle;
        framebuffer.pitches[index] = *stride;
        framebuffer.offsets[index] = *offset;
        framebuffer.modifier[index] = *modifier;
    }
    ioctl_struct(
        imported.file.as_raw_fd(),
        DRM_IOCTL_MODE_ADDFB2,
        &mut framebuffer,
    )?;
    if framebuffer.fb_id == 0 {
        return Err(KmsError::InvalidInput(
            "DRM returned an invalid DMA-BUF framebuffer",
        ));
    }
    imported.framebuffer_id = framebuffer.fb_id;
    Ok(imported)
}

fn get_connector(fd: i32, connector_id: u32) -> Result<ConnectorInfo, KmsError> {
    let mut probe_mode = ModeInfo::default();
    let mut info = ModeGetConnector {
        count_modes: 1,
        modes_ptr: (&mut probe_mode as *mut ModeInfo) as usize as u64,
        connector_id,
        ..ModeGetConnector::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_GETCONNECTOR, &mut info)?;
    if info.count_modes > MAX_CONNECTOR_MODES || info.count_encoders > MAX_CONNECTOR_ENCODERS {
        return Err(KmsError::ResourceLimit);
    }
    let mut modes = vec![ModeInfo::default(); info.count_modes as usize];
    let mut encoder_ids = vec![0u32; info.count_encoders as usize];
    let mut attempts = 0;
    loop {
        // GETCONNECTOR copies props and prop values whenever their count
        // fields are nonzero. This path only needs modes and encoders; leave
        // count_props zero so the returned count cannot make the kernel write
        // through a null props pointer on the next call (EFAULT).
        info.props_ptr = 0;
        info.prop_values_ptr = 0;
        info.count_props = 0;
        info.modes_ptr = slice_ptr(&modes);
        info.encoders_ptr = slice_ptr(&encoder_ids);
        info.count_modes = modes.len() as u32;
        info.count_encoders = encoder_ids.len() as u32;
        ioctl_struct(fd, DRM_IOCTL_MODE_GETCONNECTOR, &mut info)?;
        if info.count_modes as usize <= modes.len()
            && info.count_encoders as usize <= encoder_ids.len()
        {
            modes.truncate(info.count_modes as usize);
            encoder_ids.truncate(info.count_encoders as usize);
            return Ok(ConnectorInfo {
                info,
                modes,
                encoder_ids,
            });
        }
        attempts += 1;
        if attempts == 3
            || info.count_modes > MAX_CONNECTOR_MODES
            || info.count_encoders > MAX_CONNECTOR_ENCODERS
        {
            return Err(KmsError::ResourceLimit);
        }
        modes.resize(info.count_modes as usize, ModeInfo::default());
        encoder_ids.resize(info.count_encoders as usize, 0);
    }
}

fn usable_mode(modes: &[ModeInfo]) -> Option<ModeInfo> {
    modes
        .iter()
        .copied()
        .find(|mode| {
            mode.kind & DRM_MODE_TYPE_PREFERRED != 0
                && frame_pixel_count(u32::from(mode.hdisplay), u32::from(mode.vdisplay)).is_ok()
        })
        .or_else(|| {
            modes.iter().copied().find(|mode| {
                frame_pixel_count(u32::from(mode.hdisplay), u32::from(mode.vdisplay)).is_ok()
            })
        })
}

fn find_compatible_crtc(
    fd: i32,
    crtc_ids: &[u32],
    encoder_ids: &[u32],
) -> Result<Option<(u32, usize)>, KmsError> {
    for encoder_id in encoder_ids {
        let mut encoder = ModeGetEncoder {
            encoder_id: *encoder_id,
            ..ModeGetEncoder::default()
        };
        ioctl_struct(fd, DRM_IOCTL_MODE_GETENCODER, &mut encoder)?;
        if let Some((index, crtc_id)) = crtc_ids.iter().enumerate().find(|(index, _)| {
            *index < u32::BITS as usize && encoder.possible_crtcs & (1u32 << *index) != 0
        }) {
            return Ok(Some((*crtc_id, index)));
        }
    }
    Ok(None)
}

fn get_crtc(fd: i32, crtc_id: u32) -> Result<ModeCrtc, KmsError> {
    let mut state = ModeCrtc {
        crtc_id,
        ..ModeCrtc::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_GETCRTC, &mut state)?;
    Ok(state)
}

fn active_connectors_for_crtc(
    fd: i32,
    connector_ids: &[u32],
    crtc_id: u32,
) -> Result<Vec<u32>, KmsError> {
    let mut active = Vec::new();
    for connector_id in connector_ids {
        let connector = get_connector(fd, *connector_id)?;
        if connector.info.encoder_id == 0 {
            continue;
        }
        let mut encoder = ModeGetEncoder {
            encoder_id: connector.info.encoder_id,
            ..ModeGetEncoder::default()
        };
        ioctl_struct(fd, DRM_IOCTL_MODE_GETENCODER, &mut encoder)?;
        if encoder.crtc_id == crtc_id {
            active.push(*connector_id);
        }
    }
    Ok(active)
}

fn create_scanout_buffer(
    fd: i32,
    width: u32,
    height: u32,
    max_bytes: u64,
) -> Result<ScanoutBuffer, KmsError> {
    let mut create = ModeCreateDumb {
        width,
        height,
        bpp: 32,
        ..ModeCreateDumb::default()
    };
    ioctl_struct(fd, DRM_IOCTL_MODE_CREATE_DUMB, &mut create)?;
    let length = match usize::try_from(create.size) {
        Ok(length) => length,
        Err(_) => {
            destroy_handle(fd, create.handle);
            return Err(KmsError::ResourceLimit);
        }
    };
    let min_size = u64::from(create.pitch)
        .checked_mul(u64::from(height))
        .ok_or(KmsError::ResourceLimit)?;
    if create.size < min_size
        || u64::from(create.pitch) < u64::from(width) * 4
        || create.size > max_bytes
        || length == 0
    {
        destroy_handle(fd, create.handle);
        return Err(KmsError::ResourceLimit);
    }

    let mut map = ModeMapDumb {
        handle: create.handle,
        ..ModeMapDumb::default()
    };
    if let Err(error) = ioctl_struct(fd, DRM_IOCTL_MODE_MAP_DUMB, &mut map) {
        destroy_handle(fd, create.handle);
        return Err(error.into());
    }
    let Ok(offset) = i64::try_from(map.offset) else {
        destroy_handle(fd, create.handle);
        return Err(KmsError::ResourceLimit);
    };
    // The DRM UAPI returns an mmap offset for this fd/handle. Length is capped
    // above before passing it to the kernel.
    let mapped = unsafe {
        mmap(
            ptr::null_mut(),
            length,
            PROT_READ | PROT_WRITE,
            MAP_SHARED,
            fd,
            offset,
        )
    };
    if mapped as isize == -1 {
        let error = io::Error::last_os_error();
        destroy_handle(fd, create.handle);
        return Err(error.into());
    }
    let Some(mapping) = NonNull::new(mapped.cast::<u8>()) else {
        unsafe {
            munmap(mapped, length);
        }
        destroy_handle(fd, create.handle);
        return Err(io::Error::other("DRM returned a null mapping").into());
    };

    let mut framebuffer = ModeFbCmd {
        width,
        height,
        pitch: create.pitch,
        bpp: 32,
        depth: 24,
        handle: create.handle,
        ..ModeFbCmd::default()
    };
    if let Err(error) = ioctl_struct(fd, DRM_IOCTL_MODE_ADDFB, &mut framebuffer) {
        unsafe {
            munmap(mapping.as_ptr().cast(), length);
        }
        destroy_handle(fd, create.handle);
        return Err(error.into());
    }
    Ok(ScanoutBuffer {
        handle: create.handle,
        framebuffer_id: framebuffer.fb_id,
        pitch: create.pitch,
        length,
        mapping,
    })
}

fn destroy_handle(fd: i32, handle: u32) {
    let mut destroy = ModeDestroyDumb { handle };
    let _ = ioctl_struct(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &mut destroy);
}

fn frame_pixel_count(width: u32, height: u32) -> Result<usize, KmsError> {
    frame_pixel_count_with_budget(width, height, MAX_OUTPUT_BYTES)
}

fn frame_pixel_count_with_budget(
    width: u32,
    height: u32,
    max_output_bytes: u64,
) -> Result<usize, KmsError> {
    if width == 0 || height == 0 {
        return Err(KmsError::InvalidInput("dimensions must be nonzero"));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or(KmsError::ResourceLimit)?;
    if pixels > MAX_OUTPUT_PIXELS || pixels > max_output_bytes / 8 {
        return Err(KmsError::ResourceLimit);
    }
    usize::try_from(pixels).map_err(|_| KmsError::ResourceLimit)
}

fn wait_for_flip(fd: i32) -> Result<(), KmsError> {
    let mut descriptor = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    let ready = loop {
        let result = unsafe { poll(&mut descriptor, 1, FLIP_TIMEOUT_MS) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        break result;
    };
    if ready == 0 {
        return Err(KmsError::FlipTimedOut);
    }
    if descriptor.revents & POLLIN == 0 {
        return Err(KmsError::UnexpectedFlipEvent);
    }

    let mut event = [0u8; 32];
    let mut received = 0;
    while received < event.len() {
        let result = unsafe {
            read(
                fd,
                event[received..].as_mut_ptr().cast(),
                event.len() - received,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if result == 0 {
            return Err(KmsError::UnexpectedFlipEvent);
        }
        received += result as usize;
    }
    let event_type = u32::from_ne_bytes(event[0..4].try_into().unwrap());
    let event_length = u32::from_ne_bytes(event[4..8].try_into().unwrap());
    let user_data = u64::from_ne_bytes(event[8..16].try_into().unwrap());
    if event_type != DRM_EVENT_FLIP_COMPLETE || event_length != event.len() as u32 || user_data != 1
    {
        return Err(KmsError::UnexpectedFlipEvent);
    }
    Ok(())
}

fn slice_ptr<T>(slice: &[T]) -> u64 {
    slice.as_ptr() as usize as u64
}

fn ioctl_noarg(fd: i32, request: c_ulong) -> io::Result<()> {
    loop {
        let result = unsafe { ioctl(fd, request) };
        if result >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn ioctl_struct<T>(fd: i32, request: c_ulong, value: &mut T) -> io::Result<()> {
    loop {
        let result = unsafe { ioctl(fd, request, value as *mut T) };
        if result >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_validation_is_bounded() {
        assert!(frame_pixel_count(0, 1).is_err());
        assert_eq!(frame_pixel_count(1920, 1080).unwrap(), 2_073_600);
        assert!(frame_pixel_count(4096, 4096).is_err());
    }

    #[test]
    fn preferred_mode_wins_over_first_listed_mode() {
        let mut modes = [ModeInfo::default(); 2];
        modes[0].hdisplay = 800;
        modes[0].vdisplay = 600;
        modes[1].hdisplay = 1920;
        modes[1].vdisplay = 1080;
        modes[1].kind = DRM_MODE_TYPE_PREFERRED;
        assert_eq!(usable_mode(&modes).unwrap().hdisplay, 1920);
    }

    #[test]
    fn mode_falls_back_to_first_when_none_is_preferred() {
        let mut modes = [ModeInfo::default(); 2];
        modes[0].hdisplay = 1024;
        modes[0].vdisplay = 768;
        modes[1].hdisplay = 1920;
        modes[1].vdisplay = 1080;
        assert_eq!(usable_mode(&modes).unwrap().hdisplay, 1024);
        assert!(usable_mode(&[]).is_none());
    }

    #[test]
    fn oversized_preferred_mode_uses_a_bounded_fallback() {
        let mut modes = [ModeInfo::default(); 2];
        modes[0].hdisplay = 4096;
        modes[0].vdisplay = 4096;
        modes[0].kind = DRM_MODE_TYPE_PREFERRED;
        modes[1].hdisplay = 1920;
        modes[1].vdisplay = 1080;
        assert_eq!(usable_mode(&modes).unwrap().hdisplay, 1920);
    }

    #[test]
    fn drm_uapi_ioctl_sizes_match_linux_headers() {
        assert_eq!(size_of::<ModeInfo>(), 68);
        assert_eq!(size_of::<ModeCardResources>(), 64);
        assert_eq!(size_of::<ModeCrtc>(), 104);
        assert_eq!(size_of::<ModeGetConnector>(), 80);
        assert_eq!(size_of::<ModePlaneResources>(), 16);
        assert_eq!(size_of::<ModeGetPlane>(), 32);
        assert_eq!(size_of::<ModeGetProperties>(), 32);
        assert_eq!(size_of::<ModeGetProperty>(), 64);
        assert_eq!(size_of::<ModePropertyEnum>(), 40);
        assert_eq!(size_of::<ModeSetClientCap>(), 16);
        assert_eq!(size_of::<ModeGemClose>(), 8);
        assert_eq!(size_of::<ModePrimeHandle>(), 12);
        assert_eq!(size_of::<ModeGetBlob>(), 16);
        assert_eq!(size_of::<ModeFbCmd2>(), 104);
        assert_eq!(size_of::<ModeAtomic>(), 56);
        assert_eq!(size_of::<ModeCreateDumb>(), 32);
        assert_eq!(size_of::<ModeFbCmd>(), 28);
        assert_eq!(size_of::<ModeMapDumb>(), 16);
        assert_eq!(size_of::<ModeCrtcPageFlip>(), 24);
        assert_eq!(DRM_IOCTL_MODE_GETPROPERTY, 0xc040_64aa as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_GETPLANERESOURCES, 0xc010_64b5 as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_GETPLANE, 0xc020_64b6 as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_GETPROPERTIES, 0xc020_64b9 as c_ulong);
        assert_eq!(DRM_IOCTL_SET_CLIENT_CAP, 0x4010_640d as c_ulong);
        assert_eq!(DRM_IOCTL_GEM_CLOSE, 0xc008_6409 as c_ulong);
        assert_eq!(DRM_IOCTL_PRIME_FD_TO_HANDLE, 0xc00c_642e as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_GETPROPBLOB, 0xc010_64a9 as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_ADDFB2, 0xc068_64b8 as c_ulong);
        assert_eq!(DRM_IOCTL_MODE_ATOMIC, 0xc038_64bc as c_ulong);
    }

    #[test]
    fn plane_discovery_enforces_resource_caps() {
        assert!(validate_count(MAX_PLANES, MAX_PLANES).is_ok());
        assert!(validate_count(MAX_PLANE_FORMATS, MAX_PLANE_FORMATS).is_ok());
        assert!(validate_count(MAX_PLANE_PROPERTIES, MAX_PLANE_PROPERTIES).is_ok());
        assert!(validate_count(MAX_PROPERTY_ENUMS, MAX_PROPERTY_ENUMS).is_ok());
        assert!(validate_count(MAX_PLANES + 1, MAX_PLANES).is_err());
        assert!(validate_count(MAX_PLANE_FORMATS + 1, MAX_PLANE_FORMATS).is_err());
        assert!(validate_count(MAX_PLANE_PROPERTIES + 1, MAX_PLANE_PROPERTIES).is_err());
        assert!(validate_count(MAX_PROPERTY_ENUMS + 1, MAX_PROPERTY_ENUMS).is_err());
    }

    #[test]
    fn plane_selection_uses_the_crtc_resource_index_bit() {
        assert!(plane_supports_crtc(0b1010, 1));
        assert!(!plane_supports_crtc(0b1010, 0));
        assert!(plane_supports_crtc(1 << 31, 31));
        assert!(!plane_supports_crtc(u32::MAX, 32));
    }

    #[test]
    fn direct_scanout_falls_back_when_frame_is_not_fullscreen_or_primary_format_is_missing() {
        let planes = [
            PlaneCapabilities {
                id: 12,
                plane_type: PlaneType::Overlay,
                formats: vec![DRM_FORMAT_XRGB8888],
            },
            PlaneCapabilities {
                id: 13,
                plane_type: PlaneType::Primary,
                formats: vec![DRM_FORMAT_ARGB8888],
            },
            PlaneCapabilities {
                id: 14,
                plane_type: PlaneType::Primary,
                formats: vec![DRM_FORMAT_XRGB8888],
            },
        ];
        assert!(!is_fullscreen_frame(1919, 1080, 1920, 1080));
        assert!(is_fullscreen_frame(1920, 1080, 1920, 1080));
        assert_eq!(select_primary_plane(&planes, DRM_FORMAT_XRGB8888), Some(14));
        assert_eq!(select_primary_plane(&planes, DRM_FORMAT_NV12), None);
    }

    #[test]
    fn direct_scanout_layout_checks_format_planes_stride_offsets_and_modifiers() {
        let valid_rgb = [DirectPlaneLayout {
            stride: 400,
            offset: 0,
            modifier: 0,
        }];
        assert!(validate_direct_scanout_layout(
            100,
            50,
            DRM_FORMAT_XRGB8888,
            &valid_rgb,
            1_000_000
        )
        .is_ok());
        assert!(
            validate_direct_scanout_layout(100, 50, DRM_FORMAT_XRGB8888, &[], 1_000_000).is_err()
        );
        assert!(validate_direct_scanout_layout(
            100,
            50,
            DRM_FORMAT_XRGB8888,
            &[DirectPlaneLayout {
                stride: 399,
                ..valid_rgb[0]
            }],
            1_000_000
        )
        .is_err());
        assert!(validate_direct_scanout_layout(
            100,
            50,
            DRM_FORMAT_XRGB8888,
            &[DirectPlaneLayout {
                offset: u32::MAX,
                ..valid_rgb[0]
            }],
            1_000_000
        )
        .is_err());
        assert!(validate_direct_scanout_layout(
            100,
            50,
            DRM_FORMAT_XRGB8888,
            &[DirectPlaneLayout {
                modifier: DRM_FORMAT_MOD_INVALID,
                ..valid_rgb[0]
            }],
            1_000_000
        )
        .is_err());

        let nv12 = [
            DirectPlaneLayout {
                stride: 4,
                offset: 0,
                modifier: 0,
            },
            DirectPlaneLayout {
                stride: 4,
                offset: 16,
                modifier: 0,
            },
        ];
        assert!(validate_direct_scanout_layout(4, 4, DRM_FORMAT_NV12, &nv12, 1_000).is_ok());
        assert!(validate_direct_scanout_layout(3, 4, DRM_FORMAT_NV12, &nv12, 1_000).is_err());
        assert!(validate_direct_scanout_layout(
            4,
            4,
            DRM_FORMAT_NV12,
            &[
                nv12[0],
                DirectPlaneLayout {
                    modifier: 1,
                    ..nv12[1]
                }
            ],
            1_000
        )
        .is_err());
    }

    #[test]
    fn format_modifier_blob_is_bounded_and_matches_format_modifier_pairs() {
        let mut blob = vec![0u8; 56];
        blob[0..4].copy_from_slice(&1u32.to_ne_bytes());
        blob[8..12].copy_from_slice(&1u32.to_ne_bytes());
        blob[12..16].copy_from_slice(&24u32.to_ne_bytes());
        blob[16..20].copy_from_slice(&1u32.to_ne_bytes());
        blob[20..24].copy_from_slice(&32u32.to_ne_bytes());
        blob[24..28].copy_from_slice(&DRM_FORMAT_XRGB8888.to_ne_bytes());
        blob[32..40].copy_from_slice(&1u64.to_ne_bytes());
        blob[40..44].copy_from_slice(&0u32.to_ne_bytes());
        blob[44..48].copy_from_slice(&0u32.to_ne_bytes());
        blob[48..56].copy_from_slice(&0u64.to_ne_bytes());
        assert!(format_modifier_blob_supports(&blob, DRM_FORMAT_XRGB8888, 0).unwrap());
        assert!(!format_modifier_blob_supports(&blob, DRM_FORMAT_ARGB8888, 0).unwrap());
        assert!(!format_modifier_blob_supports(&blob, DRM_FORMAT_XRGB8888, 1).unwrap());

        blob[12..16].copy_from_slice(&4u32.to_ne_bytes());
        assert!(format_modifier_blob_supports(&blob, DRM_FORMAT_XRGB8888, 0).is_err());
        assert!(validate_count(MAX_FORMAT_MODIFIERS + 1, MAX_FORMAT_MODIFIERS).is_err());
    }

    #[test]
    fn plane_type_is_decoded_from_the_kernel_enum_name() {
        let enum_name = |value: &str| {
            let mut name = [0i8; 32];
            for (dst, src) in name.iter_mut().zip(value.bytes()) {
                *dst = src as i8;
            }
            name
        };
        assert!(property_name_is_type(&enum_name("type")));
        assert!(!property_name_is_type(&enum_name("rotation")));
        assert_eq!(
            decode_plane_type(&enum_name("Primary"), 0),
            PlaneType::Primary
        );
        assert_eq!(
            decode_plane_type(&enum_name("Cursor"), 1),
            PlaneType::Cursor
        );
        assert_eq!(
            decode_plane_type(&enum_name("Overlay"), 2),
            PlaneType::Overlay
        );
        assert_eq!(
            decode_plane_type(&enum_name("Other"), 99),
            PlaneType::Unknown(99)
        );
    }
}
