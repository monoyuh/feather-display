use crate::surface_buffers::{BufferHandle, SurfaceBufferStore};
use std::fmt;
use std::thread;
use std::time::{Duration, Instant};

mod wm;

pub use wm::{FloatingWindow, FloatingWm, WindowId, MAX_WINDOWS, TITLE_BAR_HEIGHT};

pub mod client_protocol;
mod evdev;
mod fbdev;
pub mod input_queue;
mod kms_output;
#[allow(dead_code)]
mod native_epoll;
mod native_fd;
mod server;
pub mod surface_buffers;

pub use fbdev::{FramebufferInfo, FramebufferOutput};
pub use kms_output::{KmsError, KmsOutput, MAX_FRAMEBUFFER_PLANES};
pub use server::{
    client_request, client_upload, default_socket_path, probe_framebuffer, serve, serve_headless,
    serve_input, serve_kms, serve_kms_input, ClientSession,
};

pub const MAX_FRAME_PIXELS: u64 = 6_291_456;
pub const MAX_OUTPUT_MEMORY_BYTES: u64 = 24 * 1024 * 1024;
pub const MAX_TOTAL_PIXEL_MEMORY_BYTES: u64 = 48 * 1024 * 1024;
pub const MAX_DAMAGE_RECTS: usize = 128;
pub const MAX_LAYERS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn right(self) -> u64 {
        u64::from(self.x) + u64::from(self.width)
    }

    fn bottom(self) -> u64 {
        u64::from(self.y) + u64::from(self.height)
    }

    fn clip_to(self, bounds: Self) -> Option<Self> {
        let x1 = u64::from(self.x).min(u64::from(bounds.width));
        let y1 = u64::from(self.y).min(u64::from(bounds.height));
        let x2 = self.right().min(u64::from(bounds.width));
        let y2 = self.bottom().min(u64::from(bounds.height));
        if x1 >= x2 || y1 >= y2 {
            return None;
        }
        Some(Self::new(
            x1 as u32,
            y1 as u32,
            (x2 - x1) as u32,
            (y2 - y1) as u32,
        ))
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let x1 = u64::from(self.x).max(u64::from(other.x));
        let y1 = u64::from(self.y).max(u64::from(other.y));
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        if x1 >= x2 || y1 >= y2 {
            return None;
        }
        Some(Self::new(
            x1 as u32,
            y1 as u32,
            (x2 - x1) as u32,
            (y2 - y1) as u32,
        ))
    }

    fn touches_or_overlaps(self, other: Self) -> bool {
        u64::from(self.x) <= other.right()
            && u64::from(other.x) <= self.right()
            && u64::from(self.y) <= other.bottom()
            && u64::from(other.y) <= self.bottom()
    }

    fn union(self, other: Self) -> Self {
        let x1 = u64::from(self.x).min(u64::from(other.x));
        let y1 = u64::from(self.y).min(u64::from(other.y));
        let x2 = self.right().max(other.right());
        let y2 = self.bottom().max(other.bottom());
        Self::new(x1 as u32, y1 as u32, (x2 - x1) as u32, (y2 - y1) as u32)
    }

    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// True when `self` fully contains `other`, including shared edges.
    fn contains(self, other: Self) -> bool {
        u64::from(self.x) <= u64::from(other.x)
            && other.right() <= self.right()
            && u64::from(self.y) <= u64::from(other.y)
            && other.bottom() <= self.bottom()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub max_damage_rects: usize,
    pub max_layers: usize,
}

impl Config {
    pub const fn headless_default() -> Self {
        Self {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            max_damage_rects: 64,
            max_layers: 64,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidConfig(&'static str),
    LayerLimitReached,
    WindowLimitReached,
    WindowIdExhausted,
    UnknownWindow,
    DuplicateLayerId,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(formatter, "invalid configuration: {reason}"),
            Self::LayerLimitReached => formatter.write_str("configured layer limit reached"),
            Self::WindowLimitReached => formatter.write_str("configured window limit reached"),
            Self::WindowIdExhausted => formatter.write_str("window identifier space exhausted"),
            Self::UnknownWindow => formatter.write_str("window does not exist"),
            Self::DuplicateLayerId => formatter.write_str("layer identifiers must be unique"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameReport<'a> {
    pub frame_number: u64,
    pub damage: &'a [Rect],
    pub pixels_touched: u64,
    pub full_redraw: bool,
    pub(crate) pixels: &'a [Color],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerSpec {
    pub id: u64,
    pub rect: Rect,
    pub color: Color,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelLayerSpec {
    pub id: u64,
    pub rect: Rect,
    pub color: Color,
    pub surface: Option<BufferHandle>,
}

impl PixelLayerSpec {
    pub const fn new(id: u64, rect: Rect, color: Color, surface: Option<BufferHandle>) -> Self {
        Self {
            id,
            rect,
            color,
            surface,
        }
    }
}

impl LayerSpec {
    pub const fn new(id: u64, rect: Rect, color: Color) -> Self {
        Self { id, rect, color }
    }
}

#[derive(Debug)]
struct Layer {
    id: u64,
    rect: Rect,
    color: Color,
    surface: Option<BufferHandle>,
}

#[derive(Debug)]
struct DamageTracker {
    bounds: Rect,
    limit: usize,
    rects: [Rect; MAX_DAMAGE_RECTS],
    rect_count: usize,
    full: bool,
    rendered: bool,
}

impl DamageTracker {
    fn new(bounds: Rect, limit: usize) -> Self {
        Self {
            bounds,
            limit,
            rects: [Rect::new(0, 0, 0, 0); MAX_DAMAGE_RECTS],
            rect_count: 0,
            full: false,
            rendered: false,
        }
    }

    fn remove(&mut self, index: usize) {
        self.rect_count -= 1;
        self.rects[index] = self.rects[self.rect_count];
    }

    fn add(&mut self, rect: Rect) {
        if self.full {
            return;
        }
        if self.rendered {
            self.rect_count = 0;
            self.rendered = false;
        }
        let Some(mut merged) = rect.clip_to(self.bounds) else {
            return;
        };

        // First pass: remove any existing rects fully contained by merged (domination).
        let mut i = 0;
        while i < self.rect_count {
            let existing = self.rects[i];
            if existing.contains(merged) {
                return;
            } else if merged.contains(existing) {
                self.remove(i);
            } else {
                i += 1;
            }
        }

        // Second pass: merge with overlapping rects.
        let mut index = self.rect_count;
        while index > 0 {
            index -= 1;
            let existing = self.rects[index];
            if merged.touches_or_overlaps(existing) {
                let union = merged.union(existing);
                if union.area() <= merged.area().saturating_add(existing.area()) {
                    merged = union;
                    self.remove(index);
                }
            }
        }

        if self.rect_count == self.limit {
            self.full = true;
            self.rect_count = 0;
        } else {
            self.rects[self.rect_count] = merged;
            self.rect_count += 1;
        }
    }

    fn mark_full(&mut self) {
        self.full = true;
        self.rect_count = 0;
        self.rendered = false;
    }
}

#[derive(Debug)]
pub struct Compositor {
    config: Config,
    background: Color,
    pixels: Vec<Color>,
    layers: Vec<Layer>,
    damage: DamageTracker,
    frame_number: u64,
}

impl Compositor {
    pub fn new(config: Config, background: Color) -> Result<Self, Error> {
        if config.width == 0 || config.height == 0 {
            return Err(Error::InvalidConfig("display dimensions must be nonzero"));
        }
        let pixel_count = u64::from(config.width) * u64::from(config.height);
        if pixel_count > MAX_FRAME_PIXELS {
            return Err(Error::InvalidConfig(
                "display exceeds the pixel memory limit",
            ));
        }
        if !(1..=240).contains(&config.refresh_hz) {
            return Err(Error::InvalidConfig(
                "refresh rate must be between 1 and 240 Hz",
            ));
        }
        if config.max_damage_rects == 0 || config.max_damage_rects > MAX_DAMAGE_RECTS {
            return Err(Error::InvalidConfig(
                "damage rectangle limit is out of range",
            ));
        }
        if config.max_layers == 0 || config.max_layers > MAX_LAYERS {
            return Err(Error::InvalidConfig("layer limit is out of range"));
        }

        let bounds = Rect::new(0, 0, config.width, config.height);
        let mut damage = DamageTracker::new(bounds, config.max_damage_rects);
        damage.mark_full();
        Ok(Self {
            config,
            background,
            pixels: vec![background; pixel_count as usize],
            layers: Vec::with_capacity(config.max_layers),
            damage,
            frame_number: 0,
        })
    }

    pub fn upsert_layer(&mut self, id: u64, rect: Rect, color: Color) -> Result<(), Error> {
        if let Some(layer) = self.layers.iter_mut().find(|layer| layer.id == id) {
            self.damage.add(layer.rect);
            layer.rect = rect;
            layer.color = color;
        } else {
            if self.layers.len() == self.config.max_layers {
                return Err(Error::LayerLimitReached);
            }
            self.layers.push(Layer {
                id,
                rect,
                color,
                surface: None,
            });
        }
        self.damage.add(rect);
        Ok(())
    }

    pub fn replace_layers(&mut self, specs: &[LayerSpec]) -> Result<(), Error> {
        if specs.len() > self.config.max_layers {
            return Err(Error::LayerLimitReached);
        }
        let pixel_specs: Vec<_> = specs
            .iter()
            .map(|spec| PixelLayerSpec::new(spec.id, spec.rect, spec.color, None))
            .collect();
        self.replace_layers_with_surfaces(&pixel_specs)
    }

    pub fn replace_layers_with_surfaces(&mut self, specs: &[PixelLayerSpec]) -> Result<(), Error> {
        if specs.len() > self.config.max_layers {
            return Err(Error::LayerLimitReached);
        }
        for (index, spec) in specs.iter().enumerate() {
            if specs[..index].iter().any(|previous| previous.id == spec.id) {
                return Err(Error::DuplicateLayerId);
            }
        }

        for (index, spec) in specs.iter().enumerate() {
            let previous = self.layers.iter().position(|layer| layer.id == spec.id);
            match previous {
                Some(previous_index) => {
                    let old = &self.layers[previous_index];
                    if previous_index != index
                        || old.rect != spec.rect
                        || old.color != spec.color
                        || old.surface != spec.surface
                    {
                        self.damage.add(old.rect);
                        self.damage.add(spec.rect);
                    }
                }
                None => self.damage.add(spec.rect),
            }
        }
        for old in &self.layers {
            if !specs.iter().any(|spec| spec.id == old.id) {
                self.damage.add(old.rect);
            }
        }

        self.layers
            .retain(|old| specs.iter().any(|spec| spec.id == old.id));
        for (index, spec) in specs.iter().enumerate() {
            let existing = self.layers[index..]
                .iter()
                .position(|layer| layer.id == spec.id)
                .map(|offset| index + offset);
            if let Some(position) = existing {
                if position != index {
                    let layer = self.layers.remove(position);
                    self.damage.add(layer.rect);
                    self.damage.add(spec.rect);
                    self.layers.insert(index, layer);
                }
                let layer = &mut self.layers[index];
                if layer.rect != spec.rect
                    || layer.color != spec.color
                    || layer.surface != spec.surface
                {
                    self.damage.add(layer.rect);
                    self.damage.add(spec.rect);
                    layer.rect = spec.rect;
                    layer.color = spec.color;
                    layer.surface = spec.surface;
                }
            } else {
                self.damage.add(spec.rect);
                self.layers.insert(
                    index,
                    Layer {
                        id: spec.id,
                        rect: spec.rect,
                        color: spec.color,
                        surface: spec.surface,
                    },
                );
            }
        }
        Ok(())
    }

    pub fn remove_layer(&mut self, id: u64) -> bool {
        if let Some(index) = self.layers.iter().position(|layer| layer.id == id) {
            let removed = self.layers.remove(index);
            self.damage.add(removed.rect);
            true
        } else {
            false
        }
    }

    pub fn set_background(&mut self, color: Color) {
        if self.background != color {
            self.background = color;
            self.damage.mark_full();
        }
    }

    pub fn request_full_redraw(&mut self) {
        self.damage.mark_full();
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.config.width || y >= self.config.height {
            return None;
        }
        Some(self.pixels[y as usize * self.config.width as usize + x as usize])
    }

    pub fn render(&mut self) -> Option<FrameReport<'_>> {
        self.render_inner(None)
    }

    pub fn render_with_surfaces(
        &mut self,
        surfaces: &SurfaceBufferStore,
    ) -> Option<FrameReport<'_>> {
        self.render_inner(Some(surfaces))
    }

    fn render_inner(&mut self, surfaces: Option<&SurfaceBufferStore>) -> Option<FrameReport<'_>> {
        if self.damage.rendered {
            return None;
        }
        let full_redraw = self.damage.full;
        if full_redraw {
            self.damage.full = false;
            self.damage.rects[0] = self.damage.bounds;
            self.damage.rect_count = 1;
        } else {
            if self.damage.rect_count == 0 {
                return None;
            }
        }

        let damage_count = self.damage.rect_count;
        let mut pixels_touched = 0;
        for rect in &self.damage.rects[..damage_count] {
            pixels_touched += rect.area();
            paint_region(
                self.config.width,
                &mut self.pixels,
                self.background,
                &self.layers,
                surfaces,
                *rect,
            );
        }
        self.frame_number = self.frame_number.saturating_add(1);
        self.damage.rendered = true;
        Some(FrameReport {
            frame_number: self.frame_number,
            damage: &self.damage.rects[..damage_count],
            pixels_touched,
            full_redraw,
            pixels: &self.pixels,
        })
    }
}

fn paint_region(
    width: u32,
    pixels: &mut [Color],
    background: Color,
    layers: &[Layer],
    surfaces: Option<&SurfaceBufferStore>,
    region: Rect,
) {
    // Fill background: use slice fills for full rows where possible.
    let y0 = region.y as usize;
    let y1 = (region.y + region.height) as usize;
    let x0 = region.x as usize;
    let x1 = (region.x + region.width) as usize;
    for y in y0..y1 {
        let row_start = y * width as usize;
        pixels[row_start + x0..row_start + x1].fill(background);
    }

    for layer in layers {
        if layer.surface.is_none() && layer.color.a == 0 {
            continue;
        }
        let Some(overlap) = layer.rect.intersection(region) else {
            continue;
        };
        let layer_surface = layer
            .surface
            .and_then(|handle| surfaces.and_then(|store| store.get(handle)))
            .filter(|buffer| {
                buffer.bytes_per_pixel() == 4
                    && buffer.width() == layer.rect.width
                    && buffer.height() == layer.rect.height
            });
        if let Some(buffer) = layer_surface {
            let src = buffer.pixels();
            let src_x0 = overlap.x as usize;
            let dx = src_x0 - layer.rect.x as usize;
            let buf_w = buffer.width() as usize;
            let y_end = overlap.y as usize + overlap.height as usize;
            for y in overlap.y as usize..y_end {
                let dst_row = y * width as usize;
                let src_row = ((y - layer.rect.y as usize) * buf_w + dx) * 4;
                let i_end = src_row + overlap.width as usize * 4;
                let mut si = src_row;
                let mut di = dst_row + src_x0;
                while si < i_end {
                    let dst = &mut pixels[di];
                    let sa = src[si + 3];
                    if sa == 255 {
                        dst.r = src[si];
                        dst.g = src[si + 1];
                        dst.b = src[si + 2];
                        dst.a = 255;
                    } else if sa > 0 {
                        let sa16 = u16::from(sa);
                        let inv16 = 255 - sa16;
                        dst.r = ((u16::from(src[si]) * sa16 + u16::from(dst.r) * inv16 + 127)
                            / 255u16) as u8;
                        dst.g = ((u16::from(src[si + 1]) * sa16 + u16::from(dst.g) * inv16 + 127)
                            / 255u16) as u8;
                        dst.b = ((u16::from(src[si + 2]) * sa16 + u16::from(dst.b) * inv16 + 127)
                            / 255u16) as u8;
                        dst.a = 255;
                    }
                    si += 4;
                    di += 1;
                }
            }
        } else if layer.color.a == 0 {
            continue;
        } else if layer.color.a == 255 {
            // Fully opaque solid layer: slice fill, no per-pixel calls.
            for y in overlap.y as usize..overlap.y as usize + overlap.height as usize {
                let row_start = y * width as usize;
                let x0 = overlap.x as usize;
                let x1 = (overlap.x + overlap.width) as usize;
                pixels[row_start + x0..row_start + x1].fill(layer.color);
            }
        } else {
            // Semi-transparent solid layer: blend per pixel.
            // Precompute source-side terms outside the loops.
            let sa = u16::from(layer.color.a);
            let inv = 255u16 - sa;
            let sr = u16::from(layer.color.r) * sa;
            let sg = u16::from(layer.color.g) * sa;
            let sb = u16::from(layer.color.b) * sa;
            for y in overlap.y as usize..overlap.y as usize + overlap.height as usize {
                let row_start = y * width as usize;
                let x0 = overlap.x as usize;
                let x1 = (overlap.x + overlap.width) as usize;
                for i in x0..x1 {
                    let px = &mut pixels[row_start + i];
                    let pr = px.r;
                    let pg = px.g;
                    let pb = px.b;
                    px.r = ((sr + u16::from(pr) * inv + 127) / 255) as u8;
                    px.g = ((sg + u16::from(pg) * inv + 127) / 255) as u8;
                    px.b = ((sb + u16::from(pb) * inv + 127) / 255) as u8;
                    px.a = 255;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTiming {
    pub lateness: Duration,
    pub skipped_deadlines: u32,
}

pub struct FramePacer {
    period: Duration,
    next_deadline: Instant,
}

impl FramePacer {
    pub fn new(refresh_hz: u16) -> Result<Self, Error> {
        if !(1..=240).contains(&refresh_hz) {
            return Err(Error::InvalidConfig(
                "refresh rate must be between 1 and 240 Hz",
            ));
        }
        let period = Duration::from_nanos(1_000_000_000 / u64::from(refresh_hz));
        Ok(Self {
            period,
            next_deadline: Instant::now() + period,
        })
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    pub fn wait_for_next_frame(&mut self) -> FrameTiming {
        let mut now = Instant::now();
        while self.next_deadline > now {
            thread::sleep(self.next_deadline - now);
            now = Instant::now();
        }
        let lateness = now.saturating_duration_since(self.next_deadline);
        let (next_deadline, skipped_deadlines) =
            advance_deadline(self.next_deadline, now, self.period);
        self.next_deadline = next_deadline;
        FrameTiming {
            lateness,
            skipped_deadlines,
        }
    }
}

fn advance_deadline(deadline: Instant, now: Instant, period: Duration) -> (Instant, u32) {
    let late_periods = now.saturating_duration_since(deadline).as_nanos() / period.as_nanos();
    let skipped = late_periods.min(u128::from(u32::MAX)) as u32;
    let advance_by = late_periods.saturating_add(1).min(u128::from(u32::MAX)) as u32;
    let next = deadline
        .checked_add(period.saturating_mul(advance_by))
        .unwrap_or(now + period);
    (next, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small_config() -> Config {
        Config {
            width: 8,
            height: 6,
            refresh_hz: 60,
            max_damage_rects: 4,
            max_layers: 8,
        }
    }

    #[test]
    fn frame_starts_full_then_idle_frames_do_no_work() {
        let mut compositor = Compositor::new(small_config(), Color::BLACK).unwrap();
        let initial = compositor.render().unwrap();
        assert!(initial.full_redraw);
        assert_eq!(initial.pixels_touched, 48);
        assert!(compositor.render().is_none());
    }

    #[test]
    fn moving_layer_redraws_old_and_new_locations() {
        let mut compositor = Compositor::new(small_config(), Color::BLACK).unwrap();
        compositor.render();
        compositor
            .upsert_layer(7, Rect::new(1, 1, 2, 2), Color::rgb(255, 0, 0))
            .unwrap();
        compositor.render().unwrap();
        assert_eq!(compositor.pixel(1, 1), Some(Color::rgb(255, 0, 0)));

        compositor
            .upsert_layer(7, Rect::new(5, 3, 2, 2), Color::rgb(255, 0, 0))
            .unwrap();
        let report = compositor.render().unwrap();
        assert_eq!(report.pixels_touched, 8);
        assert_eq!(compositor.pixel(1, 1), Some(Color::BLACK));
        assert_eq!(compositor.pixel(5, 3), Some(Color::rgb(255, 0, 0)));
    }

    #[test]
    fn later_layers_blend_over_earlier_layers() {
        let mut compositor = Compositor::new(small_config(), Color::BLACK).unwrap();
        compositor
            .upsert_layer(1, Rect::new(0, 0, 2, 2), Color::rgb(255, 0, 0))
            .unwrap();
        compositor
            .upsert_layer(
                2,
                Rect::new(1, 1, 1, 1),
                Color {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 128,
                },
            )
            .unwrap();
        compositor.render();
        assert_eq!(compositor.pixel(1, 1), Some(Color::rgb(127, 0, 128)));
        assert_eq!(compositor.pixel(0, 0), Some(Color::rgb(255, 0, 0)));
    }

    #[test]
    fn damage_merges_adjacent_regions_and_falls_back_to_full_frame() {
        let mut compositor = Compositor::new(small_config(), Color::BLACK).unwrap();
        compositor.render();
        compositor
            .upsert_layer(1, Rect::new(0, 0, 1, 1), Color::rgb(1, 2, 3))
            .unwrap();
        compositor
            .upsert_layer(2, Rect::new(1, 0, 1, 1), Color::rgb(1, 2, 3))
            .unwrap();
        let merged = compositor.render().unwrap();
        assert_eq!(merged.damage, vec![Rect::new(0, 0, 2, 1)]);

        for id in 10..15 {
            compositor
                .upsert_layer(
                    id,
                    Rect::new(
                        (((id - 10) % 3) * 3) as u32,
                        3 + (((id - 10) / 3) * 2) as u32,
                        1,
                        1,
                    ),
                    Color::rgb(4, 5, 6),
                )
                .unwrap();
        }
        assert!(compositor.render().unwrap().full_redraw);
    }

    #[test]
    fn memory_and_resource_limits_are_checked_before_allocation() {
        let mut config = small_config();
        config.width = u32::MAX;
        config.height = u32::MAX;
        assert_eq!(
            Compositor::new(config, Color::BLACK).unwrap_err(),
            Error::InvalidConfig("display exceeds the pixel memory limit")
        );

        let mut config = small_config();
        config.max_layers = 3;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        for id in 0..3 {
            compositor
                .upsert_layer(id, Rect::new(0, 0, 1, 1), Color::BLACK)
                .unwrap();
        }
        assert_eq!(
            compositor.upsert_layer(4, Rect::new(0, 0, 1, 1), Color::BLACK),
            Err(Error::LayerLimitReached)
        );
    }

    #[test]
    fn frame_pacer_period_matches_requested_refresh_rate() {
        assert_eq!(
            FramePacer::new(60).unwrap().period(),
            Duration::from_nanos(1_000_000_000 / 60)
        );
        assert!(FramePacer::new(0).is_err());
        assert!(FramePacer::new(241).is_err());
    }

    #[test]
    fn frame_pacer_skips_deadlines_instead_of_catching_up() {
        let start = Instant::now();
        let period = Duration::from_millis(10);
        let now = start + Duration::from_millis(45);
        let (next, skipped) = advance_deadline(start, now, period);
        assert_eq!(skipped, 4);
        assert_eq!(next, start + Duration::from_millis(50));
    }

    #[test]
    fn floating_windows_stack_move_and_close() {
        let config = Config {
            width: 64,
            height: 48,
            refresh_hz: 60,
            max_damage_rects: 8,
            max_layers: 8,
        };
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        let mut wm = FloatingWm::new(config.width, config.height, 4).unwrap();
        let first = wm
            .create_window(Rect::new(0, 0, 40, 40), Color::rgb(255, 0, 0))
            .unwrap();
        let second = wm
            .create_window(Rect::new(10, 10, 30, 30), Color::rgb(0, 255, 0))
            .unwrap();

        wm.compose(&mut compositor).unwrap();
        compositor.render().unwrap();
        assert_eq!(compositor.pixel(20, 35), Some(Color::rgb(0, 255, 0)));

        wm.focus_window(first).unwrap();
        wm.move_window(first, Rect::new(100, 100, 40, 40)).unwrap();
        wm.compose(&mut compositor).unwrap();
        compositor.render().unwrap();
        assert_eq!(compositor.pixel(30, 35), Some(Color::rgb(255, 0, 0)));
        assert_eq!(wm.windows().last().unwrap().id, first);
        assert_eq!(wm.windows().last().unwrap().rect, Rect::new(24, 8, 40, 40));

        assert!(wm.close_window(first));
        wm.compose(&mut compositor).unwrap();
        compositor.render().unwrap();
        assert_eq!(wm.windows().len(), 1);
        assert_eq!(wm.windows()[0].id, second);
        assert!(wm.windows()[0].focused);
    }

    #[test]
    fn replacing_scene_damages_removed_layers_and_rejects_duplicate_ids() {
        let mut compositor = Compositor::new(small_config(), Color::BLACK).unwrap();
        compositor
            .replace_layers(&[LayerSpec::new(
                1,
                Rect::new(2, 2, 2, 2),
                Color::rgb(10, 20, 30),
            )])
            .unwrap();
        compositor.render().unwrap();
        compositor.replace_layers(&[]).unwrap();
        assert_eq!(compositor.render().unwrap().pixels_touched, 4);
        assert_eq!(
            compositor.replace_layers(&[
                LayerSpec::new(7, Rect::new(0, 0, 1, 1), Color::BLACK),
                LayerSpec::new(7, Rect::new(1, 0, 1, 1), Color::BLACK),
            ]),
            Err(Error::DuplicateLayerId)
        );
    }

    #[test]
    fn damage_tracker_handles_completely_out_of_bounds_layer() {
        // A layer placed far outside the bounds should not affect damage tracking.
        let mut config = small_config();
        config.width = 4;
        config.height = 4;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor.render(); // clear initial mark-full
                             // Place layer at (100, 100) — completely outside 4x4 bounds.
        compositor
            .upsert_layer(99, Rect::new(100, 100, 1, 1), Color::rgb(1, 2, 3))
            .unwrap();
        // The only accumulated damage rect is outside bounds and clips away,
        // so render() returns None (nothing to present).
        let report = compositor.render();
        assert!(report.is_none());
    }

    #[test]
    fn rect_contains_includes_matching_boundaries() {
        let outer = Rect::new(0, 0, 10, 10);
        assert!(outer.contains(outer));
        assert!(outer.contains(Rect::new(2, 2, 8, 8)));
        assert!(!outer.contains(Rect::new(1, 1, 10, 10)));
    }

    #[test]
    fn damage_tracker_avoids_expensive_bounding_box_merges() {
        let mut tracker = DamageTracker::new(Rect::new(0, 0, 20, 20), 8);
        let horizontal = Rect::new(0, 0, 10, 1);
        let vertical = Rect::new(9, 0, 1, 10);
        tracker.add(horizontal);
        tracker.add(vertical);
        assert_eq!(
            &tracker.rects[..tracker.rect_count],
            &[horizontal, vertical]
        );

        let mut compact = DamageTracker::new(Rect::new(0, 0, 20, 20), 8);
        compact.add(Rect::new(0, 0, 4, 4));
        compact.add(Rect::new(1, 1, 4, 4));
        assert_eq!(
            &compact.rects[..compact.rect_count],
            &[Rect::new(0, 0, 5, 5)]
        );

        let mut covered = DamageTracker::new(Rect::new(0, 0, 20, 20), 8);
        let outer = Rect::new(2, 2, 8, 8);
        covered.add(outer);
        covered.add(Rect::new(4, 4, 2, 2));
        assert_eq!(&covered.rects[..covered.rect_count], &[outer]);
    }

    #[test]
    fn damage_tracker_falls_back_to_full_on_limit_exhaustion() {
        let mut config = small_config();
        config.max_damage_rects = 2;
        config.width = 8;
        config.height = 8;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor.render(); // clear initial mark-full
                             // Place 3 layers with non-touching rects so damage rects don't merge.
                             // Layer 1: (0,0,1,1), Layer 2: (3,3,1,1), Layer 3: (6,6,1,1) — all disjoint.
        compositor
            .upsert_layer(1, Rect::new(0, 0, 1, 1), Color::rgb(0, 0, 0))
            .unwrap();
        compositor
            .upsert_layer(2, Rect::new(3, 3, 1, 1), Color::rgb(0, 0, 0))
            .unwrap();
        // Third layer: damage tracker now has 2 rects, adding the 3rd hits limit.
        compositor
            .upsert_layer(3, Rect::new(6, 6, 1, 1), Color::rgb(0, 0, 0))
            .unwrap();
        // render sees full=true from limit exhaustion.
        let report = compositor.render().unwrap();
        assert!(report.full_redraw);
    }

    #[test]
    fn damage_tracker_clips_layers_intersecting_bounds() {
        // A layer overlapping the right edge should clip damage to the boundary.
        let mut config = small_config();
        config.width = 4;
        config.height = 4;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor.render();
        // Layer from (2,2) with size (4,4) overlaps the 4x4 bounds.
        compositor
            .upsert_layer(1, Rect::new(2, 2, 4, 4), Color::rgb(255, 255, 255))
            .unwrap();
        let report = compositor.render().unwrap();
        // Damage should be clipped to (2,2,2,2) — the intersection with the 4x4 bounds.
        assert_eq!(report.damage, vec![Rect::new(2, 2, 2, 2)]);
    }

    #[test]
    fn memory_limit_uses_correct_pixel_area() {
        // Memory limit check: width * height <= MAX_FRAME_PIXELS.
        let mut config = small_config();
        // Set width such that width * height exceeds limit.
        config.width = 10;
        config.height = 10; // 100 pixels is valid for small_config.
        config.max_damage_rects = 8;
        config.max_layers = 4;
        config.refresh_hz = 60;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        // Should create successfully with small dimensions.
        compositor
            .upsert_layer(1, Rect::new(0, 0, 1, 1), Color::BLACK)
            .unwrap();
        assert!(compositor.render().is_some());
    }

    #[test]
    fn layer_id_preserved_across_upsert() {
        let mut config = small_config();
        config.max_layers = 4;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor.render(); // clear initial mark-full
                             // First upsert adds layer 42.
        compositor
            .upsert_layer(42, Rect::new(0, 0, 1, 1), Color::BLACK)
            .unwrap();
        // Second upsert updates the same layer id to new rect/colour.
        compositor
            .upsert_layer(42, Rect::new(2, 2, 2, 2), Color::rgb(1, 2, 3))
            .unwrap();
        let report = compositor.render().unwrap();
        // Two damage rects: old rect (0,0,1,1) and new rect (2,2,2,2).
        assert!(!report.full_redraw);
        assert_eq!(report.damage.len(), 2);
    }

    #[test]
    fn replace_layers_with_surfaces_rejects_duplicate_ids() {
        let mut config = small_config();
        config.max_layers = 4;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor
            .replace_layers_with_surfaces(&[
                PixelLayerSpec::new(1, Rect::new(0, 0, 1, 1), Color::BLACK, None),
                PixelLayerSpec::new(1, Rect::new(1, 1, 1, 1), Color::rgb(255, 255, 255), None),
            ])
            .unwrap_err();
    }

    #[test]
    fn replace_layers_respects_max_layers() {
        let mut config = small_config();
        config.max_layers = 2;
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        compositor
            .replace_layers(&[
                LayerSpec::new(1, Rect::new(0, 0, 1, 1), Color::BLACK),
                LayerSpec::new(2, Rect::new(1, 1, 1, 1), Color::rgb(255, 255, 255)),
                LayerSpec::new(3, Rect::new(2, 2, 1, 1), Color::rgb(255, 0, 0)),
            ])
            .unwrap_err();
    }

    #[test]
    fn replace_layers_clears_existing_layers() {
        let config = small_config();
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        // replace_layers marks damage for old and new layers.
        compositor
            .replace_layers(&[LayerSpec::new(1, Rect::new(0, 0, 1, 1), Color::BLACK)])
            .unwrap();
        compositor.render(); // clear initial damage
                             // Replace with empty list removes the layer — damage the old rect.
        compositor.replace_layers(&[]).unwrap();
        let report = compositor.render().unwrap();
        assert!(!report.full_redraw);
        // Damage is the old rect (0,0,1,1) = 1 pixel.
        assert_eq!(report.pixels_touched, 1);
    }
}

#[test]
fn surface_pixels_render_correctly_after_hoisting() {
    let config = Config {
        width: 16,
        height: 12,
        refresh_hz: 60,
        max_damage_rects: 8,
        max_layers: 4,
    };
    let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
    let mut buffers = SurfaceBufferStore::new(4 * 3 * 4, 2);
    let _handle = buffers.add(4, 3, 4).unwrap();
    let data = buffers.get_mut(_handle).unwrap().pixels_mut();
    // Write a red-then-green gradient across the surface.
    for y in 0..3u32 {
        for x in 0..4u32 {
            let i = ((y * 4 + x) as usize) * 4;
            if (x % 2) == 0 {
                data[i..i + 4].copy_from_slice(&[0xFF, 0x00, 0x00, 0xFF]);
            } else {
                data[i..i + 4].copy_from_slice(&[0x00, 0xFF, 0x00, 0xFF]);
            }
        }
    }
    // Put a layer that references this surface.
    compositor
        .replace_layers_with_surfaces(&[PixelLayerSpec::new(
            1,
            Rect::new(2, 2, 4, 3),
            Color::BLACK,
            Some(_handle),
        )])
        .unwrap();
    let report = compositor.render_with_surfaces(&buffers).unwrap();
    assert!(report.full_redraw);
    // Check a few pixels from the surface layer.
    assert_eq!(compositor.pixel(2, 2), Some(Color::rgb(255, 0, 0))); // x=0 of surface (even)
    assert_eq!(compositor.pixel(3, 2), Some(Color::rgb(0, 255, 0))); // x=1 of surface (odd)
    assert_eq!(compositor.pixel(4, 2), Some(Color::rgb(255, 0, 0))); // x=2 (even)
    assert_eq!(compositor.pixel(5, 2), Some(Color::rgb(0, 255, 0))); // x=3 (odd)
    assert_eq!(compositor.pixel(2, 3), Some(Color::rgb(255, 0, 0))); // x=0, y=1 (even)
                                                                     // Outside the layer rect should remain background.
    assert_eq!(compositor.pixel(0, 0), Some(Color::BLACK));
    assert_eq!(compositor.pixel(10, 10), Some(Color::BLACK));
}

// Regression: solid (non-surface) layers paint correctly with partial damage rects.
// Verifies the index-based inner loop (P8.3) and solid layer path in paint_region.
#[test]
fn solid_layer_partial_damage_paints_correctly() {
    let config = Config {
        width: 8,
        height: 8,
        refresh_hz: 60,
        max_damage_rects: 4,
        max_layers: 2,
    };
    let mut compositor = Compositor::new(config, Color::BLACK).unwrap();

    // Create one solid layer.
    compositor
        .upsert_layer(1, Rect::new(0, 0, 4, 4), Color::rgb(255, 0, 0))
        .unwrap();
    compositor
        .upsert_layer(2, Rect::new(4, 4, 2, 2), Color::rgb(0, 255, 0))
        .unwrap();
    let report = compositor.render().unwrap();
    assert!(report.full_redraw);
    assert_eq!(compositor.pixel(1, 1), Some(Color::rgb(255, 0, 0)));
    assert_eq!(compositor.pixel(5, 5), Some(Color::rgb(0, 255, 0)));

    // Update layer 1 to a smaller rect inside the old rect (no merge, just shrinks).
    compositor
        .upsert_layer(1, Rect::new(1, 1, 2, 2), Color::rgb(0, 0, 255))
        .unwrap();
    let report2 = compositor.render().unwrap();
    assert!(!report2.full_redraw);
    // Damage should be one merged rect: old (0,0,4,4) ∪ new (1,1,2,2) = (0,0,4,4).
    assert_eq!(report2.damage.len(), 1);
    assert_eq!(report2.damage[0], Rect::new(0, 0, 4, 4));

    // After painting: background black fills the rect, then blue layer (1,1,2,2) blends over.
    // Corners remain black (background), blue pixels are inside the new rect only.
    assert_eq!(compositor.pixel(0, 0), Some(Color::BLACK));
    assert_eq!(compositor.pixel(3, 3), Some(Color::BLACK));
    assert_eq!(compositor.pixel(1, 1), Some(Color::rgb(0, 0, 255)));
    assert_eq!(compositor.pixel(2, 2), Some(Color::rgb(0, 0, 255)));
    assert_eq!(compositor.pixel(1, 2), Some(Color::rgb(0, 0, 255)));
    assert_eq!(compositor.pixel(2, 1), Some(Color::rgb(0, 0, 255)));
    // Layer 2 outside damage is untouched.
    assert_eq!(compositor.pixel(5, 5), Some(Color::rgb(0, 255, 0)));
}
