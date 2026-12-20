//! Optional, dependency-free GBM DMA-BUF allocation for native Linux clients.
//!
//! This module does not load GBM until [`GbmLibrary::load`] is called. It only
//! allocates client buffers; it does not import them into KMS or implement
//! compositor/server-side direct scanout. A caller must supply a valid DRM fd
//! and choose a storage-byte upper bound appropriate for the requested format.
//!
//! The allocation policy bounds dimensions, pixels, modifier/plane metadata,
//! and reported layout size. The byte estimate is checked before invoking GBM;
//! the returned per-plane strides and offsets are checked again before the BO
//! is retained. The estimate must conservatively cover the format's allocation.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fmt;
use std::fs::File;
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::Arc;

const GBM_BO_USE_SCANOUT: u32 = 1 << 0;
const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;
const F_DUPFD_CLOEXEC: c_int = 1030;
const F_GETFD: c_int = 1;
const MAX_GBM_PLANES: usize = 4;
const HARD_MAX_WIDTH: u32 = 16_384;
const HARD_MAX_HEIGHT: u32 = 16_384;
const HARD_MAX_PIXELS: u64 = 16_777_216;
const HARD_MAX_BYTES: u64 = 256 * 1024 * 1024;
const HARD_MAX_MODIFIERS: usize = 64;

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
}

unsafe extern "C" {
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}

type CreateDevice = unsafe extern "C" fn(c_int) -> *mut c_void;
type DeviceDestroy = unsafe extern "C" fn(*mut c_void);
type IsFormatSupported = unsafe extern "C" fn(*mut c_void, u32, u32) -> c_int;
type CreateWithModifiers2 =
    unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u64, c_uint, u32) -> *mut c_void;
type BoDestroy = unsafe extern "C" fn(*mut c_void);
type GetPlaneCount = unsafe extern "C" fn(*mut c_void) -> c_int;
type GetStrideForPlane = unsafe extern "C" fn(*mut c_void, c_int) -> u32;
type GetOffset = unsafe extern "C" fn(*mut c_void, c_int) -> u32;
type GetModifier = unsafe extern "C" fn(*mut c_void) -> u64;
type GetFdForPlane = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

/// Errors from loading GBM or creating/exporting a buffer.
#[derive(Debug)]
pub enum GbmError {
    /// `libgbm.so.1` could not be opened.
    LibraryLoad(String),
    /// The loaded GBM library does not implement a symbol required by this API.
    UnsupportedSymbol(&'static str),
    /// Duplicating the caller's DRM fd failed.
    DuplicateFd(io::Error),
    /// GBM could not create a device from the duplicated fd.
    DeviceCreation(String),
    /// The policy is zero-valued or exceeds the module's hard safety caps.
    InvalidPolicy,
    /// Width or height is zero or exceeds the policy.
    InvalidDimensions,
    /// The requested pixel count exceeds the policy.
    PixelLimitExceeded,
    /// The caller's conservative storage estimate exceeds the byte budget.
    ByteLimitExceeded { requested: u64, limit: u64 },
    /// No modifiers were provided, or the modifier list exceeds its cap.
    InvalidModifierSet,
    /// GBM reports that the format is not scanout-capable on this device.
    UnsupportedFormat { format: u32 },
    /// GBM could not allocate a BO for the requested format/modifiers.
    BufferCreation(String),
    /// GBM returned a modifier not present in the caller's requested set.
    UnexpectedModifier { modifier: u64 },
    /// GBM returned zero planes or more planes than the configured maximum.
    InvalidPlaneCount { count: i32 },
    /// A returned plane layout is incomplete or exceeds the byte budget.
    InvalidPlaneMetadata { plane: usize },
    /// Exporting or validating a plane fd failed.
    PlaneFd { plane: usize, source: io::Error },
    /// A small bounded metadata/fd vector could not be allocated.
    AllocationFailed,
}

impl fmt::Display for GbmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryLoad(message) => write!(formatter, "could not load libgbm: {message}"),
            Self::UnsupportedSymbol(symbol) => {
                write!(formatter, "loaded libgbm lacks required symbol {symbol}")
            }
            Self::DuplicateFd(error) => write!(formatter, "could not duplicate DRM fd: {error}"),
            Self::DeviceCreation(message) => {
                write!(formatter, "could not create GBM device: {message}")
            }
            Self::InvalidPolicy => {
                formatter.write_str("GBM allocation policy is invalid or exceeds hard caps")
            }
            Self::InvalidDimensions => formatter.write_str("GBM buffer dimensions are invalid"),
            Self::PixelLimitExceeded => formatter.write_str("GBM buffer exceeds the pixel limit"),
            Self::ByteLimitExceeded { requested, limit } => write!(
                formatter,
                "GBM buffer needs an estimated {requested} bytes, exceeding the {limit}-byte limit"
            ),
            Self::InvalidModifierSet => {
                formatter.write_str("GBM modifier set is empty or too large")
            }
            Self::UnsupportedFormat { format } => write!(
                formatter,
                "GBM format {format:#010x} is not scanout-capable"
            ),
            Self::BufferCreation(message) => {
                write!(formatter, "could not create GBM buffer: {message}")
            }
            Self::UnexpectedModifier { modifier } => write!(
                formatter,
                "GBM returned unrequested modifier {modifier:#018x}"
            ),
            Self::InvalidPlaneCount { count } => {
                write!(formatter, "GBM returned invalid plane count {count}")
            }
            Self::InvalidPlaneMetadata { plane } => write!(
                formatter,
                "GBM returned invalid or over-budget metadata for plane {plane}"
            ),
            Self::PlaneFd { plane, source } => {
                write!(formatter, "could not export plane {plane} fd: {source}")
            }
            Self::AllocationFailed => {
                formatter.write_str("could not allocate bounded GBM metadata")
            }
        }
    }
}

impl std::error::Error for GbmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DuplicateFd(error) | Self::PlaneFd { source: error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Finite per-buffer resource and metadata limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationPolicy {
    pub max_width: u32,
    pub max_height: u32,
    pub max_pixels: u64,
    pub max_bytes: u64,
    pub max_planes: usize,
    pub max_modifiers: usize,
}

impl AllocationPolicy {
    /// A conservative fullscreen-oriented policy (up to 8.3 MP / 64 MiB).
    pub const DEFAULT: Self = Self {
        max_width: 8_192,
        max_height: 8_192,
        max_pixels: 8_388_608,
        max_bytes: 64 * 1024 * 1024,
        max_planes: MAX_GBM_PLANES,
        max_modifiers: 16,
    };

    /// Check policy values against non-configurable ceilings before use.
    pub fn validate(self) -> Result<(), GbmError> {
        if self.max_width == 0
            || self.max_height == 0
            || self.max_width > HARD_MAX_WIDTH
            || self.max_height > HARD_MAX_HEIGHT
            || self.max_pixels == 0
            || self.max_pixels > HARD_MAX_PIXELS
            || self.max_bytes == 0
            || self.max_bytes > HARD_MAX_BYTES
            || self.max_planes == 0
            || self.max_planes > MAX_GBM_PLANES
            || self.max_modifiers == 0
            || self.max_modifiers > HARD_MAX_MODIFIERS
        {
            return Err(GbmError::InvalidPolicy);
        }
        Ok(())
    }

    fn validate_request(
        self,
        width: u32,
        height: u32,
        bytes_per_pixel_upper_bound: u32,
        modifiers: &[u64],
    ) -> Result<(), GbmError> {
        self.validate()?;
        if width == 0 || height == 0 || width > self.max_width || height > self.max_height {
            return Err(GbmError::InvalidDimensions);
        }
        if modifiers.is_empty() || modifiers.len() > self.max_modifiers {
            return Err(GbmError::InvalidModifierSet);
        }
        if bytes_per_pixel_upper_bound == 0 || bytes_per_pixel_upper_bound > 16 {
            return Err(GbmError::InvalidPolicy);
        }
        let pixels = u64::from(width)
            .checked_mul(u64::from(height))
            .ok_or(GbmError::PixelLimitExceeded)?;
        if pixels > self.max_pixels {
            return Err(GbmError::PixelLimitExceeded);
        }
        let estimated_bytes = pixels
            .checked_mul(u64::from(bytes_per_pixel_upper_bound))
            .ok_or(GbmError::ByteLimitExceeded {
                requested: u64::MAX,
                limit: self.max_bytes,
            })?;
        if estimated_bytes > self.max_bytes {
            return Err(GbmError::ByteLimitExceeded {
                requested: estimated_bytes,
                limit: self.max_bytes,
            });
        }
        Ok(())
    }
}

/// Metadata for one GBM storage plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaneInfo {
    /// Row stride in bytes.
    pub stride: u32,
    /// Byte offset of this plane in the BO.
    pub offset: u32,
    /// DRM format modifier selected by GBM.
    pub modifier: u64,
}

/// Dynamically loaded GBM entry points. Loading this type does not open a DRM fd.
#[derive(Clone)]
pub struct GbmLibrary {
    api: Arc<Api>,
}

impl fmt::Debug for GbmLibrary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("GbmLibrary").finish_non_exhaustive()
    }
}

impl GbmLibrary {
    /// Load `libgbm.so.1` now and resolve every symbol needed by this module.
    pub fn load() -> Result<Self, GbmError> {
        let name = CStr::from_bytes_with_nul(b"libgbm.so.1\0").expect("static library name");
        unsafe {
            let handle = dlopen(name.as_ptr(), RTLD_NOW | RTLD_LOCAL);
            let handle =
                NonNull::new(handle).ok_or_else(|| GbmError::LibraryLoad(last_dl_error()))?;
            let library = DynamicLibrary { handle };
            let api = Api::load(library)?;
            Ok(Self { api: Arc::new(api) })
        }
    }

    /// Create a GBM device while preserving the caller's ownership of `drm_fd`.
    /// The fd is duplicated and kept alive until all buffers and device handles drop.
    pub fn create_device(&self, drm_fd: BorrowedFd<'_>) -> Result<GbmDevice, GbmError> {
        let duplicate = unsafe { fcntl(drm_fd.as_raw_fd(), F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 {
            return Err(GbmError::DuplicateFd(io::Error::last_os_error()));
        }
        let drm_file = unsafe { File::from_raw_fd(duplicate) };
        let raw_device = unsafe { (self.api.create_device)(drm_file.as_raw_fd()) };
        let device =
            NonNull::new(raw_device).ok_or_else(|| GbmError::DeviceCreation(last_os_error()))?;
        Ok(GbmDevice {
            inner: Arc::new(DeviceInner {
                device,
                drm_file,
                api: self.api.clone(),
            }),
        })
    }
}

/// A GBM device tied to a duplicated DRM fd and loaded-library lifetime.
#[derive(Clone)]
pub struct GbmDevice {
    inner: Arc<DeviceInner>,
}

impl fmt::Debug for GbmDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GbmDevice")
            .field("drm_fd", &self.inner.drm_file.as_raw_fd())
            .finish_non_exhaustive()
    }
}

impl GbmDevice {
    /// Allocate a scanout BO for one explicitly requested format/modifier set.
    ///
    /// `bytes_per_pixel_upper_bound` is a caller-supplied conservative bound for
    /// this format. It is checked before allocation; returned plane spans are
    /// also checked against `policy.max_bytes`. GBM's modifier allocator is
    /// called with `GBM_BO_USE_SCANOUT` and never falls back to implicit create.
    pub fn create_scanout_buffer(
        &self,
        width: u32,
        height: u32,
        format: u32,
        modifiers: &[u64],
        bytes_per_pixel_upper_bound: u32,
        policy: AllocationPolicy,
    ) -> Result<GbmBuffer, GbmError> {
        policy.validate_request(width, height, bytes_per_pixel_upper_bound, modifiers)?;
        if unsafe {
            (self.inner.api.is_format_supported)(
                self.inner.device.as_ptr(),
                format,
                GBM_BO_USE_SCANOUT,
            )
        } == 0
        {
            return Err(GbmError::UnsupportedFormat { format });
        }
        let count = c_uint::try_from(modifiers.len()).map_err(|_| GbmError::InvalidModifierSet)?;
        let raw_bo = unsafe {
            (self.inner.api.create_with_modifiers2)(
                self.inner.device.as_ptr(),
                width,
                height,
                format,
                modifiers.as_ptr(),
                count,
                GBM_BO_USE_SCANOUT,
            )
        };
        let bo = NonNull::new(raw_bo).ok_or_else(|| GbmError::BufferCreation(last_os_error()))?;
        let mut buffer = GbmBuffer {
            bo,
            device: self.inner.clone(),
            width,
            height,
            format,
            planes: Vec::new(),
        };
        buffer.populate_planes(modifiers, policy)?;
        Ok(buffer)
    }
}

/// An allocated GBM BO. Its device and library remain alive until it is destroyed.
pub struct GbmBuffer {
    bo: NonNull<c_void>,
    device: Arc<DeviceInner>,
    width: u32,
    height: u32,
    format: u32,
    planes: Vec<PlaneInfo>,
}

impl fmt::Debug for GbmBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GbmBuffer")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &format_args!("{:#010x}", self.format))
            .field("planes", &self.planes)
            .finish()
    }
}

impl GbmBuffer {
    pub const fn width(&self) -> u32 {
        self.width
    }
    pub const fn height(&self) -> u32 {
        self.height
    }
    pub const fn format(&self) -> u32 {
        self.format
    }
    pub fn plane_count(&self) -> usize {
        self.planes.len()
    }
    pub fn planes(&self) -> &[PlaneInfo] {
        &self.planes
    }

    /// Export a new owned fd for every storage plane, suitable for SCM_RIGHTS.
    /// If any plane export fails, already-exported descriptors are closed.
    pub fn export_plane_fds(&self) -> Result<Vec<OwnedFd>, GbmError> {
        let mut fds = Vec::new();
        fds.try_reserve_exact(self.planes.len())
            .map_err(|_| GbmError::AllocationFailed)?;
        for plane in 0..self.planes.len() {
            let raw_fd =
                unsafe { (self.device.api.get_fd_for_plane)(self.bo.as_ptr(), plane as c_int) };
            if raw_fd < 0 {
                return Err(GbmError::PlaneFd {
                    plane,
                    source: io::Error::last_os_error(),
                });
            }
            let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            if unsafe { fcntl(owned_fd.as_raw_fd(), F_GETFD) } < 0 {
                return Err(GbmError::PlaneFd {
                    plane,
                    source: io::Error::last_os_error(),
                });
            }
            fds.push(owned_fd);
        }
        Ok(fds)
    }

    fn populate_planes(
        &mut self,
        requested_modifiers: &[u64],
        policy: AllocationPolicy,
    ) -> Result<(), GbmError> {
        let count = unsafe { (self.device.api.get_plane_count)(self.bo.as_ptr()) };
        if count <= 0 || count as usize > policy.max_planes {
            return Err(GbmError::InvalidPlaneCount { count });
        }
        let modifier = unsafe { (self.device.api.get_modifier)(self.bo.as_ptr()) };
        let mut raw_planes = [(0_u32, 0_u32); MAX_GBM_PLANES];
        for index in 0..count as usize {
            let stride =
                unsafe { (self.device.api.get_stride_for_plane)(self.bo.as_ptr(), index as c_int) };
            let offset = unsafe { (self.device.api.get_offset)(self.bo.as_ptr(), index as c_int) };
            raw_planes[index] = (stride, offset);
        }
        self.planes = validate_plane_metadata(
            count,
            &raw_planes[..count as usize],
            self.height,
            modifier,
            requested_modifiers,
            policy,
        )?;
        Ok(())
    }
}

fn validate_plane_metadata(
    count: i32,
    raw_planes: &[(u32, u32)],
    height: u32,
    modifier: u64,
    requested_modifiers: &[u64],
    policy: AllocationPolicy,
) -> Result<Vec<PlaneInfo>, GbmError> {
    if count <= 0 || count as usize > policy.max_planes || raw_planes.len() != count as usize {
        return Err(GbmError::InvalidPlaneCount { count });
    }
    if !requested_modifiers.contains(&modifier) {
        return Err(GbmError::UnexpectedModifier { modifier });
    }

    let mut planes = Vec::new();
    planes
        .try_reserve_exact(raw_planes.len())
        .map_err(|_| GbmError::AllocationFailed)?;
    for (index, &(stride, offset)) in raw_planes.iter().enumerate() {
        if stride == 0 {
            return Err(GbmError::InvalidPlaneMetadata { plane: index });
        }
        // Treat every plane as full-height: conservative for subsampled formats.
        let span = u64::from(stride)
            .checked_mul(u64::from(height))
            .and_then(|length| u64::from(offset).checked_add(length));
        if span.is_none_or(|end| end > policy.max_bytes) {
            return Err(GbmError::InvalidPlaneMetadata { plane: index });
        }
        planes.push(PlaneInfo {
            stride,
            offset,
            modifier,
        });
    }
    Ok(planes)
}

impl Drop for GbmBuffer {
    fn drop(&mut self) {
        unsafe { (self.device.api.bo_destroy)(self.bo.as_ptr()) };
    }
}

struct DeviceInner {
    device: NonNull<c_void>,
    drm_file: File,
    api: Arc<Api>,
}

impl Drop for DeviceInner {
    fn drop(&mut self) {
        unsafe { (self.api.device_destroy)(self.device.as_ptr()) };
    }
}

struct Api {
    _library: DynamicLibrary,
    create_device: CreateDevice,
    device_destroy: DeviceDestroy,
    is_format_supported: IsFormatSupported,
    create_with_modifiers2: CreateWithModifiers2,
    bo_destroy: BoDestroy,
    get_plane_count: GetPlaneCount,
    get_stride_for_plane: GetStrideForPlane,
    get_offset: GetOffset,
    get_modifier: GetModifier,
    get_fd_for_plane: GetFdForPlane,
}

impl Api {
    unsafe fn load(library: DynamicLibrary) -> Result<Self, GbmError> {
        let handle = library.handle.as_ptr();
        macro_rules! symbol {
            ($name:literal, $kind:ty) => {{
                let c_name = CStr::from_bytes_with_nul(concat!($name, "\0").as_bytes())
                    .expect("static symbol name");
                let pointer = dlsym(handle, c_name.as_ptr());
                if pointer.is_null() {
                    return Err(GbmError::UnsupportedSymbol($name));
                }
                assert_eq!(mem::size_of::<$kind>(), mem::size_of_val(&pointer));
                mem::transmute_copy::<*mut c_void, $kind>(&pointer)
            }};
        }
        Ok(Self {
            _library: library,
            create_device: symbol!("gbm_create_device", CreateDevice),
            device_destroy: symbol!("gbm_device_destroy", DeviceDestroy),
            is_format_supported: symbol!("gbm_device_is_format_supported", IsFormatSupported),
            create_with_modifiers2: symbol!("gbm_bo_create_with_modifiers2", CreateWithModifiers2),
            bo_destroy: symbol!("gbm_bo_destroy", BoDestroy),
            get_plane_count: symbol!("gbm_bo_get_plane_count", GetPlaneCount),
            get_stride_for_plane: symbol!("gbm_bo_get_stride_for_plane", GetStrideForPlane),
            get_offset: symbol!("gbm_bo_get_offset", GetOffset),
            get_modifier: symbol!("gbm_bo_get_modifier", GetModifier),
            get_fd_for_plane: symbol!("gbm_bo_get_fd_for_plane", GetFdForPlane),
        })
    }
}

struct DynamicLibrary {
    handle: NonNull<c_void>,
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        unsafe { dlclose(self.handle.as_ptr()) };
    }
}

fn last_dl_error() -> String {
    unsafe {
        let message = dlerror();
        if message.is_null() {
            "dynamic loader returned no detail".to_owned()
        } else {
            CStr::from_ptr(message).to_string_lossy().into_owned()
        }
    }
}

fn last_os_error() -> String {
    io::Error::last_os_error().to_string()
}

#[cfg(test)]
mod tests {
    use super::{validate_plane_metadata, AllocationPolicy, GbmError, GbmLibrary, HARD_MAX_BYTES};

    #[test]
    fn allocation_policy_checks_dimensions_pixels_estimate_and_caps() {
        let policy = AllocationPolicy::DEFAULT;
        assert!(policy.validate().is_ok());
        assert!(matches!(
            policy.validate_request(0, 10, 4, &[0]),
            Err(GbmError::InvalidDimensions)
        ));
        assert!(matches!(
            policy.validate_request(8192, 2048, 4, &[0]),
            Err(GbmError::PixelLimitExceeded)
        ));
        assert!(matches!(
            policy.validate_request(4096, 2048, 9, &[0]),
            Err(GbmError::ByteLimitExceeded { .. })
        ));
        assert!(matches!(
            policy.validate_request(64, 64, 4, &[]),
            Err(GbmError::InvalidModifierSet)
        ));
        assert!(matches!(
            AllocationPolicy {
                max_bytes: HARD_MAX_BYTES + 1,
                ..policy
            }
            .validate(),
            Err(GbmError::InvalidPolicy)
        ));
    }

    #[test]
    fn dynamic_loading_resolves_gbm_without_opening_a_drm_device() {
        match GbmLibrary::load() {
            Ok(library) => assert!(format!("{library:?}").contains("GbmLibrary")),
            Err(GbmError::LibraryLoad(_)) => {} // GBM is optional on systems without it.
            Err(error) => panic!("installed GBM is missing a required symbol: {error}"),
        }
    }

    #[test]
    fn validates_plane_metadata_and_rejects_unbounded_or_unrequested_layouts() {
        let policy = AllocationPolicy::DEFAULT;
        let planes =
            validate_plane_metadata(2, &[(4096, 0), (2048, 8_847_360)], 2160, 7, &[7], policy)
                .unwrap();
        assert_eq!(planes.len(), 2);
        assert_eq!(planes[0].stride, 4096);
        assert_eq!(planes[1].offset, 8_847_360);
        assert!(planes.iter().all(|plane| plane.modifier == 7));

        assert!(matches!(
            validate_plane_metadata(0, &[], 10, 7, &[7], policy),
            Err(GbmError::InvalidPlaneCount { count: 0 })
        ));
        assert!(matches!(
            validate_plane_metadata(1, &[(0, 0)], 10, 7, &[7], policy),
            Err(GbmError::InvalidPlaneMetadata { plane: 0 })
        ));
        assert!(matches!(
            validate_plane_metadata(1, &[(4096, 0)], 10, 8, &[7], policy),
            Err(GbmError::UnexpectedModifier { modifier: 8 })
        ));
        assert!(matches!(
            validate_plane_metadata(1, &[(4096, u32::MAX)], 10, 7, &[7], policy),
            Err(GbmError::InvalidPlaneMetadata { plane: 0 })
        ));
        assert!(matches!(
            validate_plane_metadata(5, &[(1, 0); 5], 1, 7, &[7], policy),
            Err(GbmError::InvalidPlaneCount { count: 5 })
        ));
    }
}
