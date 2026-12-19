//! The user's hands: the keyboard, the pointer, and the window they drag.

use devlib_wayland::wire::{self, Fixed, Kind, ObjectId, wl_keyboard, wl_pointer, wl_seat, wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};

use super::{Done, Peer, Shared};
use crate::{
    keys::KeyName,
    kit::Kit,
    scene::{Act, At, Button, Press, Scroll, SeatHas, State},
};

/// The errors of interfaces whose numbers the client has no use for, from the protocols' XML.
const SEAT_MISSING_CAPABILITY: u32 = 0;
const CURSOR_INVALID_SHAPE: u32 = 1;
/// How far one step of a wheel scrolls, as `libinput` has it.
const WHEEL: f32 = 15.0;

/// What the user drags.
#[derive(Clone, Copy, Debug)]
struct Drag {
    of: u32,
    /// The edges, as `xdg_toplevel.resize_edge` has them; 0 moves the window.
    edges: u32,
    from: At,
    size: [i32; 2],
}

/// Where the user's hands are.
#[derive(Debug)]
pub(super) struct Hands {
    has: SeatHas,
    focus: Option<u32>,
    over: Option<u32>,
    at: At,
    /// The keys and buttons that are down, the buttons with their press's serial.
    keys: Vec<u32>,
    buttons: Vec<(u32, u32)>,
    locked: u32,
    drag: Option<Drag>,
}

impl Hands {
    pub(super) const fn new(has: SeatHas) -> Self {
        Self {
            has,
            focus: None,
            over: None,
            at: [0.0; 2],
            keys: Vec::new(),
            buttons: Vec::new(),
            locked: 0,
            drag: None,
        }
    }

    /// The window the pointer is over.
    pub(super) const fn over(&self) -> Option<u32> {
        self.over
    }

    /// Whether the user is moving the window.
    pub(super) fn moves(&self, of: u32) -> bool {
        self.drag.is_some_and(|d| d.of == of && d.edges == 0)
    }
}

impl Peer {
    /// Says what the seat has.
    pub(super) fn seat_is(&mut self, on: u32) {
        use wl_seat::capability::{KEYBOARD, POINTER};
        let SeatHas { keyboard, pointer } = self.hands.has;
        let capabilities = u32::from(keyboard) * KEYBOARD + u32::from(pointer) * POINTER;
        self.tell(on, &wl_seat::Event::capabilities { capabilities });
        self.tell(on, &wl_seat::Event::name { name: "seat0".into() });
    }

    pub(super) fn hand(&mut self, shared: &Shared, on: u32, kind: Kind, op: u16, body: &[u8]) -> Done {
        match kind {
            Kind::wl_seat => match self.parse(op, body)? {
                // A seat that has lost the thing since the request was sent still answers it.
                wl_seat::Request::get_keyboard { id } => {
                    let id = self.make(id, Kind::wl_keyboard, 0)?;
                    let seat = &shared.scene.compositor.seat;
                    self.send_keymap(&shared.kit, id, &seat.keymap);
                    let (rate, delay) = (i32::from(seat.repeat.rate), i32::try_from(seat.repeat.delay.as_millis()).unwrap_or(i32::MAX));
                    self.tell(id, &wl_keyboard::Event::repeat_info { rate, delay });
                }
                wl_seat::Request::get_pointer { id } => {
                    if !self.hands.has.pointer && shared.seen().count("wl_seat.get_pointer") == 1 {
                        return Err(self.wrong(on, SEAT_MISSING_CAPABILITY, "a pointer of a seat that never had one"));
                    }
                    self.make(id, Kind::wl_pointer, 0)?;
                }
                wl_seat::Request::release {} => {}
            },
            Kind::wp_cursor_shape_manager_v1 => {
                if let wp_cursor_shape_manager_v1::Request::get_pointer { cursor_shape_device, pointer } = self.parse(op, body)? {
                    self.kind_of(pointer, Kind::wl_pointer)?;
                    self.make(cursor_shape_device, Kind::wp_cursor_shape_device_v1, 0)?;
                }
            }
            Kind::wp_cursor_shape_device_v1 => {
                if let wp_cursor_shape_device_v1::Request::set_shape { shape, .. } = self.parse(op, body)? {
                    if !(1..=36).contains(&shape) {
                        return Err(self.wrong(on, CURSOR_INVALID_SHAPE, format!("cursor {shape}")));
                    }
                    shared.seen().cursors.push(shape);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Sends the keyboard's layout. It names the layout and holds no keys.
    pub(super) fn send_keymap(&mut self, kit: &Kit, on: u32, name: &str) {
        let text = format!("xkb_keymap {{\n  xkb_keycodes {{ }};\n  xkb_types {{ }};\n  xkb_compat {{ }};\n  xkb_symbols \"pc+{name}\" {{ }};\n}};\n\0");
        self.out_fds.push_back((self.out.len(), kit.file(c"keymap", text.as_bytes())));
        let event = wl_keyboard::Event::keymap {
            format: wl_keyboard::keymap_format::XKB_V1,
            fd: wire::Fd,
            size: u32::try_from(text.len()).unwrap_or(0),
        };
        self.tell(on, &event);
    }

    fn keyboards(&mut self, event: &wl_keyboard::Event) {
        for on in self.all(Kind::wl_keyboard) {
            self.tell(on, event);
        }
    }

    fn pointers(&mut self, event: &wl_pointer::Event) {
        for on in self.all(Kind::wl_pointer) {
            self.tell(on, event);
        }
    }

    /// Ends one moment of the pointer.
    fn moment(&mut self) {
        self.pointers(&wl_pointer::Event::frame {});
    }

    fn time(&self) -> u32 {
        u32::try_from((self.now.as_nanos() / 1_000_000) & 0xffff_ffff).unwrap_or(0)
    }

    fn modifiers(&mut self) {
        let serial = self.serial();
        let depressed = self.hands.keys.iter().filter_map(|k| u16::try_from(*k).ok()).fold(0, |all, k| all | KeyName(k).modifies().0);
        self.keyboards(&wl_keyboard::Event::modifiers {
            serial,
            mods_depressed: depressed,
            mods_latched: 0,
            mods_locked: self.hands.locked,
            group: 0,
        });
    }

    /// Gives the keyboard to a window, or to none.
    fn focus(&mut self, shared: &Shared, to: Option<u32>) {
        let from = self.hands.focus;
        if from == to {
            return;
        }
        self.hands.focus = to;
        if let Some((of, surface)) = from.and_then(|of| Some((of, ObjectId::new(of)?))) {
            let serial = self.serial();
            self.keyboards(&wl_keyboard::Event::leave { serial, surface });
            self.surface(of).standing.active = false;
            self.configure(shared, of);
        }
        if let Some((of, surface)) = to.and_then(|of| Some((of, ObjectId::new(of)?))) {
            let serial = self.serial();
            let keys = self.hands.keys.iter().flat_map(|k| k.to_ne_bytes()).collect();
            self.keyboards(&wl_keyboard::Event::enter { serial, surface, keys });
            self.modifiers();
            self.surface(of).standing.active = true;
            self.configure(shared, of);
        }
    }

    /// Moves the pointer to a place in a window.
    fn point(&mut self, shared: &Shared, of: u32, at: At) {
        self.hands.at = at;
        if let Some(Drag { of, edges, from, size }) = self.hands.drag {
            if edges != 0 {
                self.drag_edge(shared, of, edges, [at[0] - from[0], at[1] - from[1]], size);
            }
            return;
        }
        let [surface_x, surface_y] = at.map(fixed);
        if self.hands.over == Some(of) {
            let time = self.time();
            self.pointers(&wl_pointer::Event::motion { time, surface_x, surface_y });
        } else {
            self.leave();
            self.hands.over = Some(of);
            let serial = self.serial();
            if let Some(surface) = ObjectId::new(of) {
                self.pointers(&wl_pointer::Event::enter {
                    serial,
                    surface,
                    surface_x,
                    surface_y,
                });
            }
        }
        self.moment();
    }

    /// The pointer leaves the window it is over. Nothing ends the moment.
    fn leave(&mut self) {
        if let Some(surface) = self.hands.over.take().and_then(ObjectId::new) {
            let serial = self.serial();
            self.pointers(&wl_pointer::Event::leave { serial, surface });
        }
    }

    fn drag_edge(&mut self, shared: &Shared, of: u32, edges: u32, [x, y]: At, size: [i32; 2]) {
        use devlib_wayland::wire::xdg_toplevel::resize_edge::{BOTTOM, LEFT, RIGHT, TOP};
        #[expect(clippy::cast_possible_truncation, reason = "a screen's width")]
        let grown = |by: f32, size: i32, less: u32, more: u32| {
            let by = by as i32;
            let by = if edges & less != 0 { -by } else { i32::from(edges & more != 0) * by };
            (size + by).max(1)
        };
        let to = [grown(x, size[0], LEFT, RIGHT), grown(y, size[1], TOP, BOTTOM)];
        let standing = &mut self.surface(of).standing;
        standing.size = to;
        standing.states = vec![State::Resizing];
        self.configure(shared, of);
    }

    /// A window asks to be dragged. Without the press it names, still down, nothing happens.
    pub(super) fn grab(&mut self, of: u32, serial: u32, edges: u32) {
        if !self.hands.buttons.iter().any(|(_, s)| *s == serial) {
            return;
        }
        let size = self.surface(of).size;
        // The compositor has the pointer now.
        self.leave();
        self.moment();
        self.hands.drag = Some(Drag { of, edges, from: self.hands.at, size });
    }

    fn press(&mut self, shared: &Shared, press: &Press) -> bool {
        let Some(of) = self.named(press.on.as_deref()) else { return false };
        if self.hands.over != Some(of) || self.hands.at != press.at {
            self.point(shared, of, press.at);
        }
        let serial = self.serial();
        self.hands.buttons.push((press.button.code(), serial));
        self.button(serial, press.button, wl_pointer::button_state::PRESSED);
        true
    }

    fn button(&mut self, serial: u32, button: Button, state: u32) {
        let time = self.time();
        self.pointers(&wl_pointer::Event::button {
            serial,
            time,
            button: button.code(),
            state,
        });
        self.moment();
    }

    fn lift(&mut self, shared: &Shared, button: Button) -> bool {
        let Some(at) = self.hands.buttons.iter().position(|(b, _)| *b == button.code()) else {
            return false;
        };
        self.hands.buttons.remove(at);
        if let Some(Drag { of, edges, .. }) = self.hands.drag.take() {
            if edges != 0 {
                self.surface(of).standing.states.clear();
                self.configure(shared, of);
            }
            self.point(shared, of, self.hands.at);
        } else {
            let serial = self.serial();
            self.button(serial, button, wl_pointer::button_state::RELEASED);
        }
        true
    }

    /// A key goes down, or up.
    pub(crate) fn key(&mut self, key: KeyName, down: bool) {
        let code = u32::from(key.0);
        if down {
            self.hands.keys.push(code);
        } else {
            self.hands.keys.retain(|k| *k != code);
        }
        let (held, locks) = key.modifies();
        if down {
            self.hands.locked ^= locks;
        }
        if self.hands.focus.is_none() {
            return;
        }
        let (serial, time) = (self.serial(), self.time());
        let state = u32::from(down);
        self.keyboards(&wl_keyboard::Event::key { serial, time, key: code, state });
        if held != 0 || locks != 0 && down {
            self.modifiers();
        }
    }

    fn scroll(&mut self, scroll: Scroll) {
        use wl_pointer::{Event, axis_source};
        let time = self.time();
        let axes = [(1, 0), (0, 1)];
        match scroll {
            Scroll::Wheel(steps) => {
                self.pointers(&Event::axis_source { axis_source: axis_source::WHEEL });
                for (axis, at) in axes.into_iter().filter(|(_, at)| steps[*at] != 0) {
                    let steps = steps[at];
                    #[expect(clippy::cast_precision_loss, reason = "a few steps")]
                    let value = fixed(steps as f32 * WHEEL);
                    self.pointers(&Event::axis_value120 { axis, value120: steps * 120 });
                    self.pointers(&Event::axis { time, axis, value });
                }
            }
            Scroll::Fingers(by) => {
                for ended in [false, true] {
                    self.pointers(&Event::axis_source { axis_source: axis_source::FINGER });
                    for (axis, at) in axes.into_iter().filter(|(_, at)| by[*at] != 0.0) {
                        let event = if ended {
                            Event::axis_stop { time, axis }
                        } else {
                            Event::axis { time, axis, value: fixed(by[at]) }
                        };
                        self.pointers(&event);
                    }
                    if !ended {
                        self.moment();
                    }
                }
            }
        }
        self.moment();
    }

    /// Does what a script says the user does; whether there was a window to do it to.
    pub(super) fn user(&mut self, shared: &Shared, act: &Act) -> bool {
        match act {
            Act::Focus(app) => {
                let of = self.named(Some(app));
                if of.is_some() {
                    self.focus(shared, of);
                }
                return of.is_some();
            }
            Act::Unfocus(app) => {
                let of = self.named(Some(app));
                if of.is_none() || self.hands.focus != of {
                    return false;
                }
                self.focus(shared, None);
            }
            Act::Key(press) => {
                self.key(press.press, true);
                return self.hands.focus.is_some();
            }
            Act::Point(point) => {
                let Some(of) = self.named(point.on.as_deref()) else { return false };
                self.point(shared, of, point.to);
            }
            Act::PointAway => {
                self.leave();
                self.moment();
            }
            Act::Click(press) => return self.press(shared, press) && self.lift(shared, press.button),
            Act::Press(press) => return self.press(shared, press),
            Act::Lift(button) => return self.lift(shared, *button),
            Act::Scroll(scroll) => {
                if self.hands.over.is_none() {
                    return false;
                }
                self.scroll(*scroll);
            }
            Act::SeatHas(has) => {
                self.hands.has = *has;
                for seat in self.all(Kind::wl_seat) {
                    self.seat_is(seat);
                }
            }
            Act::InputFlood(many) => {
                let Some(of) = self.named(None) else { return false };
                let mut at = 0.0;
                for n in 0..*many {
                    at = if at >= 60.0 { 0.0 } else { at + 0.25 };
                    self.point(shared, of, [at, at]);
                    // A press in between, so that the motions are not one.
                    if n % 2 == 1 {
                        let serial = self.serial();
                        self.button(serial, Button::Left, u32::from(n % 4 == 1));
                    }
                }
            }
            _ => {}
        }
        true
    }

    /// A window is gone: the keyboard and the pointer are not on it any more.
    pub(super) fn hands_off(&mut self, of: u32) {
        if self.hands.drag.is_some_and(|d| d.of == of) {
            self.hands.drag = None;
        }
        if self.hands.over == Some(of) {
            self.leave();
            self.moment();
        }
        if self.hands.focus == Some(of) {
            self.hands.focus = None;
            if let Some(surface) = ObjectId::new(of) {
                let serial = self.serial();
                self.keyboards(&wl_keyboard::Event::leave { serial, surface });
            }
        }
    }
}

#[expect(clippy::cast_possible_truncation, reason = "a place on a screen")]
fn fixed(n: f32) -> Fixed {
    Fixed((n * 256.0) as i32)
}
