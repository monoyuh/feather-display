//! A bounded store for owned, tightly packed pixel buffers.
//!
//! The byte budget counts the logical pixel bytes (`pixels().len()`), and the
//! buffer budget counts live buffers. Slot metadata is also bounded: the store
//! never creates more slots than `max_buffers`; removed slots are reused unless
//! their generation counter is exhausted. This is a per-store payload bound,
//! not a cap on total process or system memory (allocator overhead, metadata,
//! and compositor output storage are separate).
//!
//! Invariants: live-buffer count never exceeds the configured count budget;
//! checked byte accounting never exceeds the configured byte budget; each
//! stored buffer has nonzero dimensions and exactly `width * height *
//! bytes_per_pixel` logical bytes; and a handle is valid only for its slot's
//! current generation.

use std::fmt;

/// Opaque identifier for one buffer currently owned by a [`SurfaceBufferStore`].
///
/// A removed buffer's handle cannot access a later buffer reusing the same slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferHandle {
    slot: usize,
    generation: u64,
}

/// A tightly packed, zero-initialized pixel buffer.
#[derive(Debug)]
pub struct SurfaceBuffer {
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    pixels: Vec<u8>,
}

impl SurfaceBuffer {
    /// Pixel width of this buffer.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Pixel height of this buffer.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Number of bytes per pixel used to size this buffer.
    pub const fn bytes_per_pixel(&self) -> usize {
        self.bytes_per_pixel
    }

    /// Immutable access to the tightly packed pixel bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Mutable access to the tightly packed pixel bytes without changing size.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }
}

/// Errors that prevent a buffer from being added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BufferError {
    /// Width, height, and bytes per pixel must all be nonzero.
    InvalidDimensions,
    /// The requested pixel-byte count cannot be represented by `usize`.
    SizeOverflow,
    /// The request would exceed the store's configured live-pixel-byte budget.
    ByteBudgetExceeded { requested: usize, available: usize },
    /// The store already contains its configured maximum number of buffers.
    BufferLimitReached,
    /// Memory allocation for pixel bytes or bounded slot metadata failed.
    AllocationFailed,
    /// All available slots are retired after exhausting their generations.
    HandleSpaceExhausted,
}

impl fmt::Display for BufferError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => {
                formatter.write_str("buffer dimensions and bytes per pixel must be nonzero")
            }
            Self::SizeOverflow => formatter.write_str("pixel buffer size overflows usize"),
            Self::ByteBudgetExceeded {
                requested,
                available,
            } => write!(
                formatter,
                "pixel buffer needs {requested} bytes, but only {available} are available"
            ),
            Self::BufferLimitReached => formatter.write_str("buffer count limit reached"),
            Self::AllocationFailed => formatter.write_str("pixel buffer allocation failed"),
            Self::HandleSpaceExhausted => formatter.write_str("buffer handle space exhausted"),
        }
    }
}

impl std::error::Error for BufferError {}

#[derive(Debug)]
struct Slot {
    generation: u64,
    buffer: Option<SurfaceBuffer>,
    retired: bool,
}

/// Owns surface pixel buffers under explicit per-store byte and count budgets.
///
/// Pixel storage and slot growth use fallible reservation before mutation.
/// The store starts without preallocating from either configured budget.
#[derive(Debug)]
pub struct SurfaceBufferStore {
    max_bytes: usize,
    max_buffers: usize,
    used_bytes: usize,
    buffer_count: usize,
    slots: Vec<Slot>,
}

impl SurfaceBufferStore {
    /// Create an empty store. Zero budgets are valid and disable additions.
    pub const fn new(max_bytes: usize, max_buffers: usize) -> Self {
        Self {
            max_bytes,
            max_buffers,
            used_bytes: 0,
            buffer_count: 0,
            slots: Vec::new(),
        }
    }

    /// Add a zero-initialized buffer and return its handle.
    ///
    /// Dimensions and bytes-per-pixel must be nonzero. The requested size is
    /// checked before allocation, and both the live byte and buffer budgets are
    /// enforced. Allocation failure leaves the store's accounting unchanged.
    pub fn add(
        &mut self,
        width: u32,
        height: u32,
        bytes_per_pixel: usize,
    ) -> Result<BufferHandle, BufferError> {
        if width == 0 || height == 0 || bytes_per_pixel == 0 {
            return Err(BufferError::InvalidDimensions);
        }

        let requested = usize::try_from(width)
            .ok()
            .and_then(|width| {
                usize::try_from(height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
            })
            .and_then(|pixels| pixels.checked_mul(bytes_per_pixel))
            .ok_or(BufferError::SizeOverflow)?;

        if self.buffer_count >= self.max_buffers {
            return Err(BufferError::BufferLimitReached);
        }
        let available = self.max_bytes - self.used_bytes;
        if requested > available {
            return Err(BufferError::ByteBudgetExceeded {
                requested,
                available,
            });
        }

        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(requested)
            .map_err(|_| BufferError::AllocationFailed)?;
        pixels.resize(requested, 0);
        let buffer = SurfaceBuffer {
            width,
            height,
            bytes_per_pixel,
            pixels,
        };

        let slot_index = if let Some(index) = self
            .slots
            .iter()
            .position(|slot| !slot.retired && slot.buffer.is_none())
        {
            index
        } else {
            if self.slots.len() >= self.max_buffers {
                return Err(BufferError::HandleSpaceExhausted);
            }
            self.slots
                .try_reserve_exact(1)
                .map_err(|_| BufferError::AllocationFailed)?;
            self.slots.push(Slot {
                generation: 0,
                buffer: None,
                retired: false,
            });
            self.slots.len() - 1
        };

        let slot = &mut self.slots[slot_index];
        debug_assert!(!slot.retired && slot.buffer.is_none());
        let handle = BufferHandle {
            slot: slot_index,
            generation: slot.generation,
        };
        slot.buffer = Some(buffer);
        self.used_bytes += requested;
        self.buffer_count += 1;
        debug_assert!(self.used_bytes <= self.max_bytes);
        debug_assert!(self.buffer_count <= self.max_buffers);
        Ok(handle)
    }

    /// Borrow a buffer if the handle is live and belongs to this store.
    pub fn get(&self, handle: BufferHandle) -> Option<&SurfaceBuffer> {
        self.slots.get(handle.slot).and_then(|slot| {
            (slot.generation == handle.generation)
                .then_some(slot.buffer.as_ref())
                .flatten()
        })
    }

    /// Mutably borrow a buffer if the handle is live and belongs to this store.
    pub fn get_mut(&mut self, handle: BufferHandle) -> Option<&mut SurfaceBuffer> {
        self.slots.get_mut(handle.slot).and_then(|slot| {
            (slot.generation == handle.generation)
                .then_some(slot.buffer.as_mut())
                .flatten()
        })
    }

    /// Remove a live buffer, drop its pixel allocation, and release its budget.
    /// Returns `false` for stale, unknown, or already removed handles.
    pub fn remove(&mut self, handle: BufferHandle) -> bool {
        let Some(slot) = self.slots.get_mut(handle.slot) else {
            return false;
        };
        if slot.generation != handle.generation {
            return false;
        }
        let Some(buffer) = slot.buffer.take() else {
            return false;
        };

        self.used_bytes -= buffer.pixels.len();
        self.buffer_count -= 1;
        if let Some(next_generation) = slot.generation.checked_add(1) {
            slot.generation = next_generation;
        } else {
            slot.retired = true;
        }
        drop(buffer);
        true
    }

    /// Current logical pixel bytes held by live buffers.
    pub const fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Current number of live buffers.
    pub const fn buffer_count(&self) -> usize {
        self.buffer_count
    }

    /// Configured logical pixel-byte budget.
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Configured maximum number of live buffers and metadata slots.
    pub const fn max_buffers(&self) -> usize {
        self.max_buffers
    }
}

#[cfg(test)]
mod tests {
    use super::{BufferError, SurfaceBufferStore};

    #[test]
    fn rejects_invalid_dimensions_and_zero_bytes_per_pixel() {
        let mut store = SurfaceBufferStore::new(64, 4);
        for (width, height, bytes_per_pixel) in [(0, 1, 4), (1, 0, 4), (1, 1, 0)] {
            assert_eq!(
                store.add(width, height, bytes_per_pixel),
                Err(BufferError::InvalidDimensions)
            );
        }
        assert_eq!(store.used_bytes(), 0);
        assert_eq!(store.buffer_count(), 0);
    }

    #[test]
    fn rejects_size_arithmetic_overflow_before_allocation() {
        let mut store = SurfaceBufferStore::new(usize::MAX, 1);
        assert_eq!(
            store.add(u32::MAX, u32::MAX, usize::MAX),
            Err(BufferError::SizeOverflow)
        );
        assert_eq!(store.used_bytes(), 0);
        assert_eq!(store.buffer_count(), 0);
    }

    #[test]
    fn enforces_byte_and_buffer_budgets() {
        let mut store = SurfaceBufferStore::new(8, 1);
        let handle = store.add(2, 1, 4).unwrap();
        assert_eq!(store.used_bytes(), 8);
        assert_eq!(store.buffer_count(), 1);
        assert_eq!(store.add(1, 1, 1), Err(BufferError::BufferLimitReached));

        assert!(store.remove(handle));
        assert_eq!(store.used_bytes(), 0);
        assert_eq!(store.buffer_count(), 0);
        assert_eq!(
            store.add(3, 1, 3),
            Err(BufferError::ByteBudgetExceeded {
                requested: 9,
                available: 8,
            })
        );

        let mut aggregate = SurfaceBufferStore::new(8, 3);
        aggregate.add(1, 1, 4).unwrap();
        aggregate.add(1, 1, 4).unwrap();
        assert_eq!(
            aggregate.add(1, 1, 1),
            Err(BufferError::ByteBudgetExceeded {
                requested: 1,
                available: 0,
            })
        );
        assert_eq!(aggregate.used_bytes(), 8);
        assert_eq!(aggregate.buffer_count(), 2);
    }

    #[test]
    fn remove_releases_budget_and_reuse_invalidates_stale_handles() {
        let mut store = SurfaceBufferStore::new(12, 2);
        let first = store.add(2, 1, 4).unwrap();
        assert_eq!(store.get(first).unwrap().pixels(), &[0; 8]);
        store.get_mut(first).unwrap().pixels_mut()[0] = 99;
        assert_eq!(store.get(first).unwrap().pixels()[0], 99);
        assert_eq!(store.used_bytes(), 8);

        assert!(store.remove(first));
        assert!(!store.remove(first));
        assert!(store.get(first).is_none());
        assert_eq!(store.used_bytes(), 0);

        let second = store.add(3, 1, 4).unwrap();
        assert_eq!(store.used_bytes(), 12);
        assert_eq!(store.buffer_count(), 1);
        assert!(store.get(second).is_some());
        assert!(store.get(first).is_none());
        assert!(store.remove(second));
        assert_eq!(store.used_bytes(), 0);
    }
}
