//! Bounded Linux evdev reader for keyboard transitions and relative pointer input.
//!
//! The backend opens devices read-only and never grabs them. The decoder uses
//! fixed-size storage and keeps a transition pending if the consumer queue is full.

use crate::input_queue::{InputEvent, InputQueue};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const O_CLOEXEC: i32 = 0x80000;
const O_NONBLOCK: i32 = 0x800;
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
const BTN_FORWARD: u16 = 0x115;
const BTN_BACK: u16 = 0x116;
const BTN_TASK: u16 = 0x117;
const BTN_MISC: u16 = 0x100;

pub(crate) const QUEUE_CAPACITY: usize = 512;
const EVENTS_PER_POLL: usize = 64;

#[cfg(target_pointer_width = "32")]
const TIME_FIELD_SIZE: usize = 4;
#[cfg(target_pointer_width = "64")]
const TIME_FIELD_SIZE: usize = 8;

#[cfg(not(any(target_pointer_width = "32", target_pointer_width = "64")))]
compile_error!("evdev supports only 32-bit and 64-bit Linux pointer layouts");

const KIND_OFFSET: usize = TIME_FIELD_SIZE * 2;
const CODE_OFFSET: usize = KIND_OFFSET + 2;
const VALUE_OFFSET: usize = CODE_OFFSET + 2;
const EVENT_SIZE: usize = VALUE_OFFSET + 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawInputEvent {
    kind: u16,
    code: u16,
    value: i32,
}

struct EventDecoder {
    width: u32,
    height: u32,
    pointer_x: i32,
    pointer_y: i32,
    carry: [u8; EVENT_SIZE],
    carry_len: usize,
    pending_event: Option<InputEvent>,
}

impl EventDecoder {
    fn new() -> Self {
        Self {
            width: 1,
            height: 1,
            pointer_x: 0,
            pointer_y: 0,
            carry: [0; EVENT_SIZE],
            carry_len: 0,
            pending_event: None,
        }
    }

    fn set_bounds(&mut self, width: u32, height: u32) -> io::Result<()> {
        const MAX_COORDINATE_EXTENT: u32 = i32::MAX as u32 + 1;
        if width == 0
            || height == 0
            || width > MAX_COORDINATE_EXTENT
            || height > MAX_COORDINATE_EXTENT
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "input bounds must be nonzero and representable as i32 coordinates",
            ));
        }
        self.width = width;
        self.height = height;
        self.pointer_x = (width / 2) as i32;
        self.pointer_y = (height / 2) as i32;
        Ok(())
    }

    fn consume_bytes<const N: usize>(
        &mut self,
        bytes: &[u8],
        queue: &mut InputQueue<N>,
    ) -> io::Result<()> {
        self.retry_pending(queue)?;

        let mut offset = 0;
        while offset < bytes.len() {
            let needed = EVENT_SIZE - self.carry_len;
            let copied = needed.min(bytes.len() - offset);
            self.carry[self.carry_len..self.carry_len + copied]
                .copy_from_slice(&bytes[offset..offset + copied]);
            self.carry_len += copied;
            offset += copied;

            if self.carry_len == EVENT_SIZE {
                let raw = decode_event(&self.carry)?;
                self.carry_len = 0;
                if let Some(event) = self.map_event(raw)? {
                    self.pending_event = Some(event);
                    self.retry_pending(queue)?;
                }
            }
        }
        Ok(())
    }

    fn map_event(&mut self, raw: RawInputEvent) -> io::Result<Option<InputEvent>> {
        let normalized = match (raw.kind, raw.code) {
            (EV_REL, REL_X) => {
                self.pointer_x = self
                    .pointer_x
                    .saturating_add(raw.value)
                    .clamp(0, self.width.saturating_sub(1) as i32);
                Some(InputEvent::PointerMotion {
                    x: self.pointer_x,
                    y: self.pointer_y,
                })
            }
            (EV_REL, REL_Y) => {
                self.pointer_y = self
                    .pointer_y
                    .saturating_add(raw.value)
                    .clamp(0, self.height.saturating_sub(1) as i32);
                Some(InputEvent::PointerMotion {
                    x: self.pointer_x,
                    y: self.pointer_y,
                })
            }
            (EV_KEY, code) => match raw.value {
                0 | 1 => {
                    let pressed = raw.value == 1;
                    match pointer_button(code) {
                        Some(button) => Some(InputEvent::PointerButton { button, pressed }),
                        None if code < BTN_MISC => Some(InputEvent::Key {
                            key: u32::from(code),
                            pressed,
                        }),
                        None => None,
                    }
                }
                2 => None,
                _ if pointer_button(code).is_some() || code < BTN_MISC => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid evdev key value {} for code {code}", raw.value),
                    ))
                }
                _ => None,
            },
            (EV_SYN, _) => None,
            _ => None,
        };
        Ok(normalized)
    }

    fn retry_pending<const N: usize>(&mut self, queue: &mut InputQueue<N>) -> io::Result<()> {
        let Some(event) = self.pending_event else {
            return Ok(());
        };
        match queue.push(event) {
            Ok(()) => {
                self.pending_event = None;
                Ok(())
            }
            Err(error) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "evdev input backpressure: could not enqueue {:?} (capacity {})",
                    error.event, error.capacity
                ),
            )),
        }
    }
}

fn pointer_button(code: u16) -> Option<u32> {
    match code {
        BTN_LEFT => Some(1),
        BTN_RIGHT => Some(3),
        BTN_MIDDLE => Some(2),
        BTN_SIDE => Some(4),
        BTN_EXTRA => Some(5),
        BTN_FORWARD => Some(6),
        BTN_BACK => Some(7),
        BTN_TASK => Some(8),
        _ => None,
    }
}

fn decode_event(bytes: &[u8]) -> io::Result<RawInputEvent> {
    if bytes.len() != EVENT_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid evdev record size: expected {EVENT_SIZE}, got {}",
                bytes.len()
            ),
        ));
    }

    let kind = u16::from_ne_bytes([bytes[KIND_OFFSET], bytes[KIND_OFFSET + 1]]);
    let code = u16::from_ne_bytes([bytes[CODE_OFFSET], bytes[CODE_OFFSET + 1]]);
    let value = i32::from_ne_bytes([
        bytes[VALUE_OFFSET],
        bytes[VALUE_OFFSET + 1],
        bytes[VALUE_OFFSET + 2],
        bytes[VALUE_OFFSET + 3],
    ]);
    Ok(RawInputEvent { kind, code, value })
}

pub(crate) struct EvdevInput {
    file: File,
    decoder: EventDecoder,
}

impl EvdevInput {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_CLOEXEC | O_NONBLOCK)
            .open(path)?;
        Ok(Self {
            file,
            decoder: EventDecoder::new(),
        })
    }

    pub(crate) fn set_bounds(&mut self, width: u32, height: u32) -> io::Result<()> {
        self.decoder.set_bounds(width, height)
    }

    pub(crate) fn poll_events(&mut self, queue: &mut InputQueue<QUEUE_CAPACITY>) -> io::Result<()> {
        let mut bytes = [0u8; EVENT_SIZE];
        for _ in 0..EVENTS_PER_POLL {
            self.decoder.retry_pending(queue)?;
            let needed = EVENT_SIZE - self.decoder.carry_len;
            match self.file.read(&mut bytes[..needed]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "input device closed",
                    ))
                }
                Ok(count) => self.decoder.consume_bytes(&bytes[..count], queue)?,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u16, code: u16, value: i32) -> [u8; EVENT_SIZE] {
        let mut bytes = [0u8; EVENT_SIZE];
        bytes[KIND_OFFSET..KIND_OFFSET + 2].copy_from_slice(&kind.to_ne_bytes());
        bytes[CODE_OFFSET..CODE_OFFSET + 2].copy_from_slice(&code.to_ne_bytes());
        bytes[VALUE_OFFSET..VALUE_OFFSET + 4].copy_from_slice(&value.to_ne_bytes());
        bytes
    }

    #[test]
    fn partial_records_wait_until_the_frame_is_complete() {
        let mut decoder = EventDecoder::new();
        decoder.set_bounds(20, 12).unwrap();
        let mut queue = InputQueue::<8>::new();
        let bytes = record(EV_REL, REL_X, 3);

        decoder.consume_bytes(&bytes[..7], &mut queue).unwrap();
        assert!(queue.is_empty());
        decoder.consume_bytes(&bytes[7..], &mut queue).unwrap();
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 13, y: 6 }));
    }

    #[test]
    fn maps_keyboard_buttons_and_bounded_relative_motion() {
        let mut decoder = EventDecoder::new();
        decoder.set_bounds(10, 8).unwrap();
        let mut queue = InputQueue::<16>::new();

        for bytes in [
            record(EV_KEY, 30, 1),
            record(EV_KEY, 30, 0),
            record(EV_KEY, BTN_LEFT, 1),
            record(EV_KEY, BTN_RIGHT, 0),
            record(EV_REL, REL_X, 20),
            record(EV_REL, REL_Y, -20),
        ] {
            decoder.consume_bytes(&bytes, &mut queue).unwrap();
        }

        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 30,
                pressed: true
            })
        );
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 30,
                pressed: false
            })
        );
        assert_eq!(
            queue.pop(),
            Some(InputEvent::PointerButton {
                button: 1,
                pressed: true
            })
        );
        assert_eq!(
            queue.pop(),
            Some(InputEvent::PointerButton {
                button: 3,
                pressed: false
            })
        );
        assert_eq!(queue.pop(), Some(InputEvent::PointerMotion { x: 9, y: 0 }));
    }

    #[test]
    fn rejects_malformed_records_and_key_values() {
        assert_eq!(
            decode_event(&[0; EVENT_SIZE - 1]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let mut decoder = EventDecoder::new();
        let mut queue = InputQueue::<4>::new();
        let error = decoder
            .consume_bytes(&record(EV_KEY, 30, 7), &mut queue)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(queue.is_empty());
    }

    #[test]
    fn queue_overflow_reports_and_retains_key_transition_for_retry() {
        let mut decoder = EventDecoder::new();
        let mut queue = InputQueue::<1>::new();
        queue
            .push(InputEvent::Key {
                key: 31,
                pressed: true,
            })
            .unwrap();

        let error = decoder
            .consume_bytes(&record(EV_KEY, 30, 1), &mut queue)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains("Key { key: 30, pressed: true }"));
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 31,
                pressed: true
            })
        );

        decoder.retry_pending(&mut queue).unwrap();
        assert_eq!(
            queue.pop(),
            Some(InputEvent::Key {
                key: 30,
                pressed: true
            })
        );
    }

    #[test]
    fn rejects_unrepresentable_bounds() {
        let mut decoder = EventDecoder::new();
        assert_eq!(
            decoder.set_bounds(0, 1).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            decoder
                .set_bounds(i32::MAX as u32 + 2, 1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
