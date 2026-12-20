use crate::{
    Color, FrameReport, Rect, MAX_FRAME_PIXELS, MAX_OUTPUT_MEMORY_BYTES,
    MAX_TOTAL_PIXEL_MEMORY_BYTES,
};
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::raw::c_ulong;
use std::path::Path;
use std::ptr;

const FBIOGET_VSCREENINFO: c_ulong = 0x4600;
const FBIOGET_FSCREENINFO: c_ulong = 0x4602;
const FBIO_WAITFORVSYNC: c_ulong = 0x4004_4620;
const FB_TYPE_PACKED_PIXELS: u32 = 0;
const FB_VISUAL_TRUECOLOR: u32 = 2;
const FB_VISUAL_DIRECTCOLOR: u32 = 4;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbVarScreenInfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbFixScreenInfo {
    id: [i8; 16],
    smem_start: c_ulong,
    smem_len: u32,
    kind: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

unsafe extern "C" {
    fn ioctl(fd: RawFd, request: c_ulong, ...) -> i32;
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferInfo {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub bits_per_pixel: u32,
    pub line_length: u32,
    pub memory_bytes: u32,
    pub vsync_available: bool,
}

pub struct FramebufferOutput {
    file: File,
    mapping: *mut u8,
    mapping_len: usize,
    info: FramebufferInfo,
    var: FbVarScreenInfo,
}

impl FramebufferOutput {
    pub fn probe(path: &Path) -> io::Result<FramebufferInfo> {
        let file = OpenOptions::new().read(true).open(path)?;
        let (var, fix) = query_info(&file)?;
        let info = validate_info(var, fix)?;
        let vsync_available = query_vsync(&file)?;
        Ok(FramebufferInfo {
            vsync_available,
            ..info
        })
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let (var, fix) = query_info(&file)?;
        let info = validate_info(var, fix)?;
        let mapping_len = fix.smem_len as usize;
        let mapping = unsafe {
            mmap(
                ptr::null_mut(),
                mapping_len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if mapping as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            file,
            mapping: mapping.cast(),
            mapping_len,
            info,
            var,
        })
    }

    pub fn info(&self) -> FramebufferInfo {
        self.info
    }

    pub fn present(&mut self, frame: &FrameReport<'_>) -> io::Result<()> {
        let _ = query_vsync(&self.file)?;
        let bytes_per_pixel = (self.info.bits_per_pixel / 8) as usize;
        for rect in frame.damage {
            self.copy_rect(frame.pixels, *rect, bytes_per_pixel)?;
        }
        Ok(())
    }

    fn copy_rect(
        &mut self,
        pixels: &[Color],
        rect: Rect,
        bytes_per_pixel: usize,
    ) -> io::Result<()> {
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                let index = y as usize * self.info.width as usize + x as usize;
                let color = *pixels.get(index).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "damage outside framebuffer")
                })?;
                let pixel = pack_color(color, self.var);
                let offset = ((u64::from(y) + u64::from(self.var.yoffset))
                    * u64::from(self.info.line_length)
                    + (u64::from(x) + u64::from(self.var.xoffset)) * bytes_per_pixel as u64)
                    as usize;
                if offset + bytes_per_pixel > self.mapping_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "framebuffer damage exceeds mapped memory",
                    ));
                }
                let bytes = pixel.to_ne_bytes();
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        self.mapping.add(offset),
                        bytes_per_pixel,
                    );
                }
            }
        }
        Ok(())
    }
}

impl Drop for FramebufferOutput {
    fn drop(&mut self) {
        unsafe {
            munmap(self.mapping.cast(), self.mapping_len);
        }
    }
}

fn query_info(file: &File) -> io::Result<(FbVarScreenInfo, FbFixScreenInfo)> {
    let mut var = FbVarScreenInfo::default();
    let mut fix = FbFixScreenInfo::default();
    let fd = file.as_raw_fd();
    let var_result = unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut var) };
    if var_result < 0 {
        return Err(io::Error::last_os_error());
    }
    let fix_result = unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) };
    if fix_result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((var, fix))
}

fn query_vsync(file: &File) -> io::Result<bool> {
    let mut crtc = 0u32;
    let result = unsafe { ioctl(file.as_raw_fd(), FBIO_WAITFORVSYNC, &mut crtc) };
    if result >= 0 {
        return Ok(true);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(22) | Some(25) | Some(38) => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

fn validate_info(var: FbVarScreenInfo, fix: FbFixScreenInfo) -> io::Result<FramebufferInfo> {
    let bits_per_pixel = var.bits_per_pixel;
    let bytes_per_pixel = bits_per_pixel / 8;
    let pixels = u64::from(var.xres) * u64::from(var.yres);
    let total_pixel_memory = pixels
        .checked_mul(4)
        .and_then(|frame_bytes| frame_bytes.checked_add(u64::from(fix.smem_len)));
    let visible_end = (u64::from(var.yoffset) + u64::from(var.yres))
        .checked_mul(u64::from(fix.line_length))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "framebuffer dimensions overflow",
            )
        })?;
    let row_end = (u64::from(var.xoffset) + u64::from(var.xres))
        .checked_mul(u64::from(bytes_per_pixel))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "framebuffer row overflows"))?;
    if var.xres == 0
        || var.yres == 0
        || pixels > MAX_FRAME_PIXELS
        || u64::from(fix.smem_len) > MAX_OUTPUT_MEMORY_BYTES
        || total_pixel_memory.is_none_or(|bytes| bytes > MAX_TOTAL_PIXEL_MEMORY_BYTES)
        || !matches!(bits_per_pixel, 16 | 24 | 32)
        || fix.kind != FB_TYPE_PACKED_PIXELS
        || !matches!(fix.visual, FB_VISUAL_TRUECOLOR | FB_VISUAL_DIRECTCOLOR)
        || var.grayscale != 0
        || var.nonstd != 0
        || var.rotate != 0
        || fix.smem_len == 0
        || fix.line_length == 0
        || row_end > u64::from(fix.line_length)
        || visible_end > u64::from(fix.smem_len)
        || !valid_field(var.red, bits_per_pixel)
        || !valid_field(var.green, bits_per_pixel)
        || !valid_field(var.blue, bits_per_pixel)
        || (var.transp.length != 0 && !valid_field(var.transp, bits_per_pixel))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported framebuffer format or dimensions",
        ));
    }
    Ok(FramebufferInfo {
        width: var.xres,
        height: var.yres,
        refresh_hz: refresh_rate(var),
        bits_per_pixel,
        line_length: fix.line_length,
        memory_bytes: fix.smem_len,
        vsync_available: false,
    })
}

fn refresh_rate(var: FbVarScreenInfo) -> u16 {
    let horizontal = u128::from(var.xres)
        + u128::from(var.left_margin)
        + u128::from(var.right_margin)
        + u128::from(var.hsync_len);
    let vertical = u128::from(var.yres)
        + u128::from(var.upper_margin)
        + u128::from(var.lower_margin)
        + u128::from(var.vsync_len);
    let clock_period = u128::from(var.pixclock);
    let rate = if horizontal == 0 || vertical == 0 || clock_period == 0 {
        60
    } else {
        1_000_000_000_000u128 / (horizontal * vertical * clock_period)
    };
    rate.clamp(1, 240) as u16
}

fn valid_field(field: FbBitfield, bits_per_pixel: u32) -> bool {
    field.length > 0
        && field.length <= 8
        && u64::from(field.offset) + u64::from(field.length) <= u64::from(bits_per_pixel)
        && field.msb_right <= 1
}

fn pack_color(color: Color, var: FbVarScreenInfo) -> u32 {
    pack_channel(color.r, var.red)
        | pack_channel(color.g, var.green)
        | pack_channel(color.b, var.blue)
        | pack_channel(color.a, var.transp)
}

fn pack_channel(value: u8, field: FbBitfield) -> u32 {
    if field.length == 0 {
        return 0;
    }
    let maximum = (1u32 << field.length) - 1;
    let mut scaled = (u32::from(value) * maximum + 127) / 255;
    if field.msb_right != 0 {
        scaled = scaled.reverse_bits() >> (u32::BITS - field.length);
    }
    scaled << field.offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_packing_respects_channel_bitfields() {
        let var = FbVarScreenInfo {
            red: FbBitfield {
                offset: 11,
                length: 5,
                msb_right: 0,
            },
            green: FbBitfield {
                offset: 5,
                length: 6,
                msb_right: 0,
            },
            blue: FbBitfield {
                offset: 0,
                length: 5,
                msb_right: 0,
            },
            ..FbVarScreenInfo::default()
        };
        assert_eq!(pack_color(Color::rgb(255, 0, 0), var), 0xf800);
        assert_eq!(pack_color(Color::rgb(0, 255, 0), var), 0x07e0);
        assert_eq!(pack_color(Color::rgb(0, 0, 255), var), 0x001f);
    }

    #[test]
    fn validates_a_32_bit_framebuffer_format() {
        let mut var = FbVarScreenInfo {
            xres: 64,
            yres: 48,
            xres_virtual: 64,
            yres_virtual: 48,
            bits_per_pixel: 32,
            ..FbVarScreenInfo::default()
        };
        var.red = FbBitfield {
            offset: 16,
            length: 8,
            msb_right: 0,
        };
        var.green = FbBitfield {
            offset: 8,
            length: 8,
            msb_right: 0,
        };
        var.blue = FbBitfield {
            offset: 0,
            length: 8,
            msb_right: 0,
        };
        let fix = FbFixScreenInfo {
            smem_len: 64 * 48 * 4,
            line_length: 64 * 4,
            kind: FB_TYPE_PACKED_PIXELS,
            visual: FB_VISUAL_TRUECOLOR,
            ..FbFixScreenInfo::default()
        };
        assert_eq!(validate_info(var, fix).unwrap().width, 64);
    }

    #[test]
    fn refresh_rate_uses_mode_timing_and_bounds_the_pacer_target() {
        let var = FbVarScreenInfo {
            xres: 1920,
            yres: 1080,
            left_margin: 148,
            right_margin: 88,
            upper_margin: 36,
            lower_margin: 4,
            hsync_len: 44,
            vsync_len: 5,
            pixclock: 6_734,
            ..FbVarScreenInfo::default()
        };
        assert_eq!(refresh_rate(var), 60);
        assert_eq!(
            refresh_rate(FbVarScreenInfo {
                ..FbVarScreenInfo::default()
            }),
            60
        );
    }
}
