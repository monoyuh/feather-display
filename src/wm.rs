use crate::input_queue::InputEvent;
use crate::surface_buffers::BufferHandle;
use crate::{Color, Compositor, Error, PixelLayerSpec, Rect, MAX_FRAME_PIXELS, MAX_LAYERS};

pub const TITLE_BAR_HEIGHT: u32 = 24;
pub const MAX_WINDOWS: usize = MAX_LAYERS / 2;
const KEY_TAB: u32 = 15;
const KEY_LEFTALT: u32 = 56;
const KEY_RIGHTALT: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(u32);

impl WindowId {
    pub const fn get(self) -> u32 {
        self.0
    }

    fn body_layer(self) -> u64 {
        u64::from(self.0) * 2
    }

    fn title_layer(self) -> u64 {
        self.body_layer() + 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloatingWindow {
    pub id: WindowId,
    pub rect: Rect,
    pub color: Color,
    pub focused: bool,
    pub surface: Option<BufferHandle>,
}

pub struct FloatingWm {
    bounds: Rect,
    max_windows: usize,
    next_id: u32,
    windows: Vec<FloatingWindow>,
    pointer_x: i32,
    pointer_y: i32,
    dragging: Option<(WindowId, i32, i32)>,
    left_alt_down: bool,
    right_alt_down: bool,
    tab_down: bool,
    focus_cycle_order: Vec<WindowId>,
    focus_cycle_index: usize,
    focus_cycle_active: bool,
}

impl FloatingWm {
    pub fn new(width: u32, height: u32, max_windows: usize) -> Result<Self, Error> {
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_FRAME_PIXELS {
            return Err(Error::InvalidConfig(
                "window-manager dimensions must fit the compositor memory limit",
            ));
        }
        if max_windows == 0 || max_windows > MAX_WINDOWS {
            return Err(Error::InvalidConfig("window limit is out of range"));
        }
        Ok(Self {
            bounds: Rect::new(0, 0, width, height),
            max_windows,
            next_id: 1,
            windows: Vec::with_capacity(max_windows),
            pointer_x: (width / 2) as i32,
            pointer_y: (height / 2) as i32,
            dragging: None,
            left_alt_down: false,
            right_alt_down: false,
            tab_down: false,
            focus_cycle_order: Vec::with_capacity(max_windows),
            focus_cycle_index: 0,
            focus_cycle_active: false,
        })
    }

    pub fn windows(&self) -> &[FloatingWindow] {
        &self.windows
    }

    pub fn create_window(&mut self, rect: Rect, color: Color) -> Result<WindowId, Error> {
        self.cancel_focus_cycle();
        if self.windows.len() == self.max_windows {
            return Err(Error::WindowLimitReached);
        }
        let id = WindowId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(Error::WindowIdExhausted)?;
        let rect = self.constrain(rect)?;
        for window in &mut self.windows {
            window.focused = false;
        }
        self.windows.push(FloatingWindow {
            id,
            rect,
            color,
            focused: true,
            surface: None,
        });
        Ok(id)
    }

    pub fn move_window(&mut self, id: WindowId, rect: Rect) -> Result<(), Error> {
        let rect = self.constrain(rect)?;
        let window = self
            .windows
            .iter_mut()
            .find(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?;
        window.rect = rect;
        Ok(())
    }

    pub fn update_window(&mut self, id: WindowId, rect: Rect, color: Color) -> Result<(), Error> {
        let rect = self.constrain(rect)?;
        let window = self
            .windows
            .iter_mut()
            .find(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?;
        window.rect = rect;
        window.color = color;
        window.surface = None;
        Ok(())
    }

    pub fn set_window_surface(
        &mut self,
        id: WindowId,
        surface: Option<BufferHandle>,
    ) -> Result<(), Error> {
        let window = self
            .windows
            .iter_mut()
            .find(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?;
        window.surface = surface;
        Ok(())
    }

    pub fn resize_window(&mut self, id: WindowId, width: u32, height: u32) -> Result<(), Error> {
        let current = self
            .windows
            .iter()
            .find(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?;
        let rect = self.constrain(Rect::new(current.rect.x, current.rect.y, width, height))?;
        self.windows
            .iter_mut()
            .find(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?
            .rect = rect;
        Ok(())
    }

    pub fn focus_window(&mut self, id: WindowId) -> Result<(), Error> {
        self.cancel_focus_cycle();
        self.raise_window(id)
    }

    fn raise_window(&mut self, id: WindowId) -> Result<(), Error> {
        let index = self
            .windows
            .iter()
            .position(|window| window.id == id)
            .ok_or(Error::UnknownWindow)?;
        let mut focused = self.windows.remove(index);
        for window in &mut self.windows {
            window.focused = false;
        }
        focused.focused = true;
        self.windows.push(focused);
        Ok(())
    }

    pub fn close_window(&mut self, id: WindowId) -> bool {
        self.cancel_focus_cycle();
        let Some(index) = self.windows.iter().position(|window| window.id == id) else {
            return false;
        };
        let was_focused = self.windows[index].focused;
        self.windows.remove(index);
        if was_focused {
            if let Some(window) = self.windows.last_mut() {
                window.focused = true;
            }
        }
        true
    }

    pub fn handle_input(&mut self, event: InputEvent) -> Result<bool, Error> {
        match event {
            InputEvent::PointerMotion { x, y } => self.handle_pointer_motion(x, y),
            InputEvent::PointerButton { button: 1, pressed } => self.handle_primary_button(pressed),
            InputEvent::Key { key, pressed } => self.handle_key(key, pressed),
            InputEvent::PointerButton { .. } => Ok(false),
        }
    }

    fn handle_key(&mut self, key: u32, pressed: bool) -> Result<bool, Error> {
        match key {
            KEY_LEFTALT => {
                self.left_alt_down = pressed;
                self.cancel_cycle_if_alt_released();
                Ok(false)
            }
            KEY_RIGHTALT => {
                self.right_alt_down = pressed;
                self.cancel_cycle_if_alt_released();
                Ok(false)
            }
            KEY_TAB => {
                if !pressed {
                    self.tab_down = false;
                    return Ok(false);
                }
                if self.tab_down {
                    return Ok(false);
                }
                self.tab_down = true;
                if self.left_alt_down || self.right_alt_down {
                    self.cycle_focus()
                } else {
                    Ok(false)
                }
            }
            _ => Ok(false),
        }
    }

    fn cycle_focus(&mut self) -> Result<bool, Error> {
        if self.windows.len() < 2 {
            return Ok(false);
        }
        if !self.focus_cycle_active {
            self.focus_cycle_order.clear();
            self.focus_cycle_order
                .extend(self.windows.iter().map(|window| window.id));
            self.focus_cycle_index = self
                .focus_cycle_order
                .iter()
                .position(|id| {
                    self.windows
                        .iter()
                        .any(|window| window.id == *id && window.focused)
                })
                .unwrap_or(self.focus_cycle_order.len() - 1);
            self.focus_cycle_active = true;
        }

        self.focus_cycle_index = if self.focus_cycle_index == 0 {
            self.focus_cycle_order.len() - 1
        } else {
            self.focus_cycle_index - 1
        };
        let next = self.focus_cycle_order[self.focus_cycle_index];
        self.raise_window(next)?;
        Ok(true)
    }

    fn cancel_cycle_if_alt_released(&mut self) {
        if !self.left_alt_down && !self.right_alt_down {
            self.cancel_focus_cycle();
        }
    }

    fn cancel_focus_cycle(&mut self) {
        self.focus_cycle_active = false;
        self.focus_cycle_order.clear();
        self.focus_cycle_index = 0;
    }

    fn handle_pointer_motion(&mut self, x: i32, y: i32) -> Result<bool, Error> {
        self.pointer_x = x.clamp(0, self.bounds.width.saturating_sub(1) as i32);
        self.pointer_y = y.clamp(0, self.bounds.height.saturating_sub(1) as i32);
        let Some((id, offset_x, offset_y)) = self.dragging else {
            return Ok(false);
        };
        let Some(window) = self.windows.iter().find(|window| window.id == id) else {
            self.dragging = None;
            return Ok(false);
        };
        let rect = Rect::new(
            (i64::from(self.pointer_x) - i64::from(offset_x)).max(0) as u32,
            (i64::from(self.pointer_y) - i64::from(offset_y)).max(0) as u32,
            window.rect.width,
            window.rect.height,
        );
        self.move_window(id, rect)?;
        Ok(true)
    }

    fn handle_primary_button(&mut self, pressed: bool) -> Result<bool, Error> {
        if !pressed {
            self.dragging = None;
            return Ok(false);
        }

        let x = i64::from(self.pointer_x);
        let y = i64::from(self.pointer_y);
        let Some(index) = self.windows.iter().rposition(|window| {
            x >= i64::from(window.rect.x)
                && x < i64::from(window.rect.x) + i64::from(window.rect.width)
                && y >= i64::from(window.rect.y)
                && y < i64::from(window.rect.y) + i64::from(window.rect.height)
        }) else {
            return Ok(false);
        };
        let window = self.windows[index];
        let changed_focus = !window.focused;
        self.cancel_focus_cycle();
        self.raise_window(window.id)?;
        let title_bottom = i64::from(window.rect.y + window.rect.height.min(TITLE_BAR_HEIGHT));
        if y < title_bottom {
            self.dragging = Some((
                window.id,
                self.pointer_x - window.rect.x as i32,
                self.pointer_y - window.rect.y as i32,
            ));
        }
        Ok(changed_focus)
    }

    pub fn compose(&self, compositor: &mut Compositor) -> Result<(), Error> {
        let mut layers =
            [PixelLayerSpec::new(0, Rect::new(0, 0, 0, 0), Color::BLACK, None); MAX_WINDOWS * 2];
        let mut layer_count = 0;
        for window in &self.windows {
            layers[layer_count] = PixelLayerSpec::new(
                window.id.body_layer(),
                window.rect,
                window.color,
                window.surface,
            );
            layer_count += 1;
            let title_height = window.rect.height.min(TITLE_BAR_HEIGHT);
            let title_color = if window.focused {
                Color::rgb(58, 125, 240)
            } else {
                Color::rgb(45, 52, 64)
            };
            layers[layer_count] = PixelLayerSpec::new(
                window.id.title_layer(),
                Rect::new(
                    window.rect.x,
                    window.rect.y,
                    window.rect.width,
                    title_height,
                ),
                title_color,
                None,
            );
            layer_count += 1;
        }
        compositor.replace_layers_with_surfaces(&layers[..layer_count])
    }

    fn constrain(&self, rect: Rect) -> Result<Rect, Error> {
        if rect.width == 0 || rect.height == 0 {
            return Err(Error::InvalidConfig("window dimensions must be nonzero"));
        }
        let width = rect.width.min(self.bounds.width);
        let height = rect.height.min(self.bounds.height);
        Ok(Rect::new(
            rect.x.min(self.bounds.width - width),
            rect.y.min(self.bounds.height - height),
            width,
            height,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(wm: &mut FloatingWm, key: u32, pressed: bool) -> bool {
        wm.handle_input(InputEvent::Key { key, pressed }).unwrap()
    }

    #[test]
    fn clicking_title_bar_focuses_and_drags_floating_window() {
        let mut wm = FloatingWm::new(100, 80, 4).unwrap();
        let window = wm
            .create_window(Rect::new(10, 12, 40, 35), Color::rgb(10, 20, 30))
            .unwrap();
        wm.create_window(Rect::new(65, 12, 20, 20), Color::rgb(30, 20, 10))
            .unwrap();
        wm.handle_input(InputEvent::PointerMotion { x: 15, y: 16 })
            .unwrap();
        assert!(wm
            .handle_input(InputEvent::PointerButton {
                button: 1,
                pressed: true,
            })
            .unwrap());
        wm.handle_input(InputEvent::PointerMotion { x: 35, y: 30 })
            .unwrap();
        let dragged = wm.windows().last().unwrap();
        assert_eq!(dragged.id, window);
        assert_eq!(dragged.rect, Rect::new(30, 26, 40, 35));
        wm.handle_input(InputEvent::PointerButton {
            button: 1,
            pressed: false,
        })
        .unwrap();
        wm.handle_input(InputEvent::PointerMotion { x: 75, y: 75 })
            .unwrap();
        assert_eq!(wm.windows().last().unwrap().rect, Rect::new(30, 26, 40, 35));
    }

    #[test]
    fn clicking_window_body_focuses_without_starting_a_drag() {
        let mut wm = FloatingWm::new(100, 80, 4).unwrap();
        wm.create_window(Rect::new(10, 10, 40, 40), Color::rgb(10, 20, 30))
            .unwrap();
        let second = wm
            .create_window(Rect::new(55, 10, 35, 40), Color::rgb(30, 20, 10))
            .unwrap();
        wm.handle_input(InputEvent::PointerMotion { x: 20, y: 35 })
            .unwrap();
        assert!(wm
            .handle_input(InputEvent::PointerButton {
                button: 1,
                pressed: true,
            })
            .unwrap());
        assert_eq!(wm.windows().last().unwrap().id, WindowId(1));
        wm.handle_input(InputEvent::PointerButton {
            button: 1,
            pressed: false,
        })
        .unwrap();
        assert_eq!(wm.windows()[0].id, second);
    }

    #[test]
    fn alt_tab_cycles_through_every_window_in_the_original_stack_order() {
        let mut wm = FloatingWm::new(200, 100, 4).unwrap();
        let windows = [
            wm.create_window(Rect::new(0, 0, 40, 40), Color::BLACK)
                .unwrap(),
            wm.create_window(Rect::new(45, 0, 40, 40), Color::BLACK)
                .unwrap(),
            wm.create_window(Rect::new(90, 0, 40, 40), Color::BLACK)
                .unwrap(),
            wm.create_window(Rect::new(135, 0, 40, 40), Color::BLACK)
                .unwrap(),
        ];

        assert!(!key(&mut wm, KEY_LEFTALT, true));
        for expected in [windows[2], windows[1], windows[0], windows[3]] {
            assert!(key(&mut wm, KEY_TAB, true));
            assert_eq!(wm.windows().last().unwrap().id, expected);
            assert!(wm.windows().last().unwrap().focused);
            assert!(!key(&mut wm, KEY_TAB, false));
        }
    }

    #[test]
    fn releasing_one_alt_modifier_keeps_cycling_until_both_are_released() {
        let mut wm = FloatingWm::new(120, 80, 3).unwrap();
        let windows = [
            wm.create_window(Rect::new(0, 0, 30, 30), Color::BLACK)
                .unwrap(),
            wm.create_window(Rect::new(35, 0, 30, 30), Color::BLACK)
                .unwrap(),
            wm.create_window(Rect::new(70, 0, 30, 30), Color::BLACK)
                .unwrap(),
        ];

        key(&mut wm, KEY_LEFTALT, true);
        key(&mut wm, KEY_RIGHTALT, true);
        assert!(key(&mut wm, KEY_TAB, true));
        assert_eq!(wm.windows().last().unwrap().id, windows[1]);
        key(&mut wm, KEY_TAB, false);

        key(&mut wm, KEY_LEFTALT, false);
        assert!(key(&mut wm, KEY_TAB, true));
        assert_eq!(wm.windows().last().unwrap().id, windows[0]);
        key(&mut wm, KEY_TAB, false);

        key(&mut wm, KEY_RIGHTALT, false);
        assert!(!key(&mut wm, KEY_TAB, true));
        assert_eq!(wm.windows().last().unwrap().id, windows[0]);
        key(&mut wm, KEY_TAB, false);
    }

    #[test]
    fn tab_without_alt_does_not_change_focus_or_stack_order() {
        let mut wm = FloatingWm::new(100, 60, 2).unwrap();
        let first = wm
            .create_window(Rect::new(0, 0, 30, 30), Color::BLACK)
            .unwrap();
        let second = wm
            .create_window(Rect::new(35, 0, 30, 30), Color::BLACK)
            .unwrap();

        assert!(!key(&mut wm, KEY_TAB, true));
        assert!(!key(&mut wm, KEY_TAB, false));
        assert_eq!(
            wm.windows()
                .iter()
                .map(|window| window.id)
                .collect::<Vec<_>>(),
            [first, second]
        );
        assert!(wm.windows().last().unwrap().focused);
    }

    #[test]
    fn click_to_raise_still_works_after_alt_tab() {
        let mut wm = FloatingWm::new(120, 80, 3).unwrap();
        let first = wm
            .create_window(Rect::new(0, 0, 30, 50), Color::BLACK)
            .unwrap();
        let second = wm
            .create_window(Rect::new(35, 0, 30, 50), Color::BLACK)
            .unwrap();
        key(&mut wm, KEY_LEFTALT, true);
        key(&mut wm, KEY_TAB, true);
        assert_eq!(wm.windows().last().unwrap().id, first);
        key(&mut wm, KEY_TAB, false);
        key(&mut wm, KEY_LEFTALT, false);

        wm.handle_input(InputEvent::PointerMotion { x: 45, y: 35 })
            .unwrap();
        assert!(wm
            .handle_input(InputEvent::PointerButton {
                button: 1,
                pressed: true,
            })
            .unwrap());
        assert_eq!(wm.windows().last().unwrap().id, second);
        assert!(wm.windows().last().unwrap().focused);
    }
}
