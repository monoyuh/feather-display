//! Normalized input events and a bounded, allocation-free event queue.
//!
//! Pointer coordinates are absolute logical-pixel positions. Button and key
//! identifiers are backend-neutral `u32` values that the input backend maps to
//! its chosen code set; `pressed` is the current state after the transition.
//!
//! The queue stores at most `N` events in inline storage. It coalesces a new
//! pointer motion only with a pointer motion at the current queue tail. All
//! other events preserve their order and are never evicted: a full queue
//! returns the rejected event to the caller in [`PushError`].

use std::fmt;

/// One normalized state change from a pointer or keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// Absolute pointer position in logical pixels.
    PointerMotion { x: i32, y: i32 },
    /// State transition for a backend-neutral pointer button identifier.
    PointerButton { button: u32, pressed: bool },
    /// State transition for a backend-neutral keyboard key identifier.
    Key { key: u32, pressed: bool },
}

/// An event that could not be inserted because the queue was full.
///
/// The event is included so callers can retry it or handle backpressure rather
/// than silently losing a key or button transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushError {
    /// The event that was not queued.
    pub event: InputEvent,
    /// The queue's fixed capacity at the time of the failed push.
    pub capacity: usize,
}

impl fmt::Display for PushError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "input queue is full (capacity {})",
            self.capacity
        )
    }
}

impl std::error::Error for PushError {}

/// A fixed-capacity FIFO for normalized input events.
///
/// `InputQueue<N>` stores exactly `N` optional event slots inline and never
/// allocates. The invariant `len <= N` is maintained by every operation. A
/// push may replace only the last queued event, and only when both that event
/// and the new event are pointer motions; this replacement does not change the
/// queue's length or the order of any non-motion event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputQueue<const N: usize> {
    slots: [Option<InputEvent>; N],
    head: usize,
    len: usize,
}

impl<const N: usize> InputQueue<N> {
    /// Create an empty queue with a compile-time capacity of `N` events.
    pub const fn new() -> Self {
        Self {
            slots: [None; N],
            head: 0,
            len: 0,
        }
    }

    /// Return the queue's fixed capacity.
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Return the number of events currently queued.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Return whether the queue contains no events.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Return whether all event slots are occupied.
    pub const fn is_full(&self) -> bool {
        self.len == N
    }

    /// Insert an event, coalescing only with an adjacent tail pointer motion.
    ///
    /// If there is no free slot and the queue tail is not a pointer motion,
    /// this returns the original event and capacity in [`PushError`]. On
    /// success, a pointer motion may replace the immediately preceding queued
    /// motion; key and button events are never replaced or evicted.
    pub fn push(&mut self, event: InputEvent) -> Result<(), PushError> {
        if let InputEvent::PointerMotion { .. } = event {
            if self.len > 0 {
                let tail = (self.head + self.len - 1) % N;
                if matches!(self.slots[tail], Some(InputEvent::PointerMotion { .. })) {
                    self.slots[tail] = Some(event);
                    return Ok(());
                }
            }
        }

        if self.is_full() {
            return Err(PushError { event, capacity: N });
        }

        // A non-full queue necessarily has N > 0, so this modulo is safe,
        // including for the supported zero-capacity queue (which is full).
        let tail = (self.head + self.len) % N;
        self.slots[tail] = Some(event);
        self.len += 1;
        Ok(())
    }

    /// Remove and return the oldest event, or `None` when the queue is empty.
    pub fn pop(&mut self) -> Option<InputEvent> {
        if self.is_empty() {
            return None;
        }

        let event = self.slots[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        event
    }
}

impl<const N: usize> Default for InputQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{InputEvent, InputQueue, PushError};

    #[test]
    fn capacity_and_empty_state_are_fixed() {
        let mut queue = InputQueue::<2>::new();
        assert_eq!(queue.capacity(), 2);
        assert!(queue.is_empty());
        assert!(!queue.is_full());
        assert_eq!(queue.pop(), None);

        queue
            .push(InputEvent::Key {
                key: 30,
                pressed: true,
            })
            .unwrap();
        queue
            .push(InputEvent::Key {
                key: 31,
                pressed: true,
            })
            .unwrap();
        assert_eq!(queue.len(), 2);
        assert!(queue.is_full());
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 30,
                pressed: true
            })
        );
        assert!(!queue.is_full());
    }

    #[test]
    fn adjacent_pointer_motions_coalesce_to_latest_position() {
        let mut queue = InputQueue::<2>::new();
        queue
            .push(InputEvent::PointerMotion { x: 1, y: 2 })
            .unwrap();
        queue
            .push(InputEvent::PointerMotion { x: 7, y: -3 })
            .unwrap();

        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 7, y: -3 }));
    }

    #[test]
    fn motion_coalescing_does_not_cross_button_or_key_events() {
        let mut queue = InputQueue::<5>::new();
        let events = [
            InputEvent::PointerMotion { x: 1, y: 1 },
            InputEvent::PointerButton {
                button: 1,
                pressed: true,
            },
            InputEvent::PointerMotion { x: 2, y: 2 },
            InputEvent::Key {
                key: 30,
                pressed: true,
            },
            InputEvent::PointerMotion { x: 3, y: 3 },
        ];
        for event in events {
            queue.push(event).unwrap();
        }

        assert_eq!(queue.len(), events.len());
        for event in events {
            assert_eq!(queue.pop(), Some(event));
        }
    }

    #[test]
    fn ordering_is_preserved_and_only_adjacent_motions_are_merged() {
        let mut queue = InputQueue::<4>::new();
        queue
            .push(InputEvent::PointerMotion { x: 1, y: 1 })
            .unwrap();
        queue
            .push(InputEvent::PointerMotion { x: 2, y: 2 })
            .unwrap();
        queue
            .push(InputEvent::PointerButton {
                button: 2,
                pressed: true,
            })
            .unwrap();
        queue
            .push(InputEvent::Key {
                key: 42,
                pressed: false,
            })
            .unwrap();

        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 2, y: 2 }));
        assert_eq!(
            queue.pop(),
            Some(InputEvent::PointerButton {
                button: 2,
                pressed: true,
            })
        );
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 42,
                pressed: false,
            })
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn wrap_around_preserves_fifo_order_and_tail_coalescing() {
        let mut queue = InputQueue::<3>::new();
        let first = InputEvent::Key {
            key: 10,
            pressed: true,
        };
        let second = InputEvent::PointerButton {
            button: 1,
            pressed: true,
        };
        let third = InputEvent::Key {
            key: 11,
            pressed: false,
        };
        queue.push(first).unwrap();
        queue.push(second).unwrap();
        queue.push(third).unwrap();
        assert_eq!(queue.pop(), Some(first));

        queue
            .push(InputEvent::PointerMotion { x: 1, y: 1 })
            .unwrap();
        queue
            .push(InputEvent::PointerMotion { x: 8, y: 9 })
            .unwrap();
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(), Some(second));
        assert_eq!(queue.pop(), Some(third));
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 8, y: 9 }));
    }

    #[test]
    fn overflow_returns_unqueued_non_motion_event_without_mutating_queue() {
        let mut queue = InputQueue::<1>::new();
        let queued = InputEvent::Key {
            key: 30,
            pressed: true,
        };
        let rejected = InputEvent::PointerButton {
            button: 1,
            pressed: false,
        };
        queue.push(queued).unwrap();

        assert_eq!(
            queue.push(rejected),
            Err(PushError {
                event: rejected,
                capacity: 1,
            })
        );
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(queued));
    }

    #[test]
    fn full_queue_still_coalesces_adjacent_motion() {
        let mut queue = InputQueue::<1>::new();
        queue
            .push(InputEvent::PointerMotion { x: 1, y: 1 })
            .unwrap();
        queue
            .push(InputEvent::PointerMotion { x: 9, y: 4 })
            .unwrap();

        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 9, y: 4 }));
    }

    #[test]
    fn zero_capacity_queue_returns_every_event() {
        let mut queue = InputQueue::<0>::new();
        let event = InputEvent::Key {
            key: 1,
            pressed: false,
        };
        assert_eq!(queue.push(event), Err(PushError { event, capacity: 0 }));
        assert!(queue.is_full());
        assert!(queue.is_empty());
    }
}
