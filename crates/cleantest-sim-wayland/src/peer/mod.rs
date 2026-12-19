//! The compositor's side of one connection: it reads requests, refuses what the protocol forbids,
//! and writes events.
//!
//! ```text
//!  bytes, descriptors ─► read ─► objects, windows ─► commits wait for their acquire point
//!                                                         │ a refresh
//!                                                         ▼
//!  events ◄─ presented, draw now ◄─ on the screen ─► replaced ─► held ─► release point raised
//! ```

mod hands;
mod images;
mod screen;
mod windows;

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use devlib_wayland::wire::{ArgKind, Bound, HEADER, Header, Kind, Malformed as NotOne, NewId, ObjectId, Wire, wl_callback, wl_compositor, wl_display, wl_registry, wp_presentation};
use worldports::{RandomStream, Syncobj, Timestamp};

use self::{hands::Hands, images::Params, screen::Held, windows::Surface};
use crate::{
    kit::{Came, Goes, Kit, Picture, table},
    scene::{Act, Faults, Malformed, Scene, SeatHas, Span},
    seen::{Refused, Seen},
};

/// The longest message `libwayland` takes.
const LONGEST: usize = 4096;
/// The globals offered, in the order of their numbers from 1.
const GLOBALS: [Kind; 10] = [
    Kind::wl_compositor,
    Kind::xdg_wm_base,
    Kind::zwp_linux_dmabuf_v1,
    Kind::wp_linux_drm_syncobj_manager_v1,
    Kind::wp_presentation,
    Kind::zxdg_decoration_manager_v1,
    Kind::wp_viewporter,
    Kind::wp_fractional_scale_manager_v1,
    Kind::wl_seat,
    Kind::wp_cursor_shape_manager_v1,
];

/// Why a connection ends: a request the protocol forbids.
pub(crate) struct Wrong {
    on: u32,
    interface: &'static str,
    code: u32,
    why: String,
}

/// A request's answer.
type Done = Result<(), Wrong>;

/// One object, and the surface it belongs to, where it belongs to one.
#[derive(Clone, Copy, Debug)]
struct Object {
    kind: Kind,
    of: u32,
}

/// What every connection of one compositor shares.
pub(crate) struct Shared {
    pub(crate) kit: Kit,
    pub(crate) scene: Scene,
    pub(crate) seen: Arc<Mutex<Seen>>,
    pub(crate) random: RandomStream,
    /// Images imported so far.
    images: u32,
    /// The acquire points a sleeping compositor is to be woken at.
    pub(crate) arm: Vec<crate::kit::Point>,
    /// Set at the commit the scene has the compositor exit at.
    pub(crate) dies: Option<crate::scene::Die>,
    /// The globals taken back.
    pub(crate) withdrawn: Vec<String>,
    /// What the seat has now.
    pub(crate) has: SeatHas,
}

impl Shared {
    pub(crate) fn new(kit: Kit, scene: Scene, seen: Arc<Mutex<Seen>>, random: RandomStream) -> Self {
        Self {
            kit,
            scene,
            seen,
            random,
            images: 0,
            arm: Vec::new(),
            dies: None,
            withdrawn: Vec::new(),
            has: SeatHas { keyboard: true, pointer: true },
        }
    }

    pub(crate) fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn find(&self, what: String) {
        self.seen().findings.push(what);
    }

    const fn faults(&self) -> &Faults {
        &self.scene.faults
    }

    /// A count within `span`.
    pub(crate) fn draw(&mut self, span: Span) -> u32 {
        let many = u64::from(span.most - span.least) + 1;
        span.least + u32::try_from(self.random.next_u64() % many).unwrap_or(0)
    }
}

/// One connection.
pub(crate) struct Peer {
    objects: BTreeMap<u32, Object>,
    /// The highest number the client has picked: the next new one is at most one more.
    highest: u32,
    /// Bytes that are no whole message yet, and descriptors no message has taken.
    bytes: Vec<u8>,
    came: VecDeque<Came>,
    /// What to send, and each descriptor with the place of its message.
    pub(crate) out: Vec<u8>,
    pub(crate) out_fds: VecDeque<(usize, Goes)>,
    /// The connection was refused something, and closes once that has gone.
    pub(crate) over: bool,
    surfaces: BTreeMap<u32, Surface>,
    params: BTreeMap<u32, Params>,
    pictures: BTreeMap<u32, Arc<Picture>>,
    timelines: BTreeMap<u32, Arc<Syncobj<Goes>>>,
    held: Vec<Held>,
    hands: Hands,
    next_buffer: u32,
    next_serial: u32,
    /// The pings not answered: each serial, and when its time is up.
    pings: Vec<(u32, Timestamp)>,
    now: Timestamp,
}

impl Peer {
    pub(crate) fn new(has: SeatHas) -> Self {
        Self {
            objects: BTreeMap::from([(1, Object { kind: Kind::wl_display, of: 0 })]),
            highest: 1,
            bytes: Vec::new(),
            came: VecDeque::new(),
            out: Vec::new(),
            out_fds: VecDeque::new(),
            over: false,
            surfaces: BTreeMap::new(),
            params: BTreeMap::new(),
            pictures: BTreeMap::new(),
            timelines: BTreeMap::new(),
            held: Vec::new(),
            hands: Hands::new(has),
            next_buffer: ObjectId::SERVER,
            next_serial: 40,
            pings: Vec::new(),
            now: Timestamp::ZERO,
        }
    }

    /// Writes an event about object `on`, if there is one.
    fn tell(&mut self, on: u32, event: &impl Wire) {
        if let Some(on) = ObjectId::new(on) {
            event.write(on, &mut self.out);
        }
    }

    fn serial(&mut self) -> u32 {
        self.next_serial += 1;
        self.next_serial
    }

    /// The numbers of the objects of a kind.
    fn all(&self, kind: Kind) -> Vec<u32> {
        self.objects.iter().filter(|(_, o)| o.kind == kind).map(|(n, _)| *n).collect()
    }

    /// Refuses a request about `on`, by a number of its interface's errors.
    fn wrong(&self, on: u32, code: u32, why: impl Into<String>) -> Wrong {
        let kind = self.objects.get(&on).map_or(Kind::wl_display, |o| o.kind);
        Wrong {
            on,
            interface: kind.interface().name,
            code,
            why: why.into(),
        }
    }

    /// Refuses a request by one of the connection's own errors.
    fn broken(&self, code: u32, why: impl Into<String>) -> Wrong {
        self.wrong(1, code, why)
    }

    /// Takes what came, and answers every whole request.
    pub(crate) fn read(&mut self, shared: &mut Shared, bytes: &[u8], fds: impl Iterator<Item = Came>, now: Timestamp) {
        self.now = now;
        self.bytes.extend_from_slice(bytes);
        self.came.extend(fds);
        while !self.over {
            match self.next(shared) {
                Ok(true) => {}
                Ok(false) => break,
                Err(wrong) => self.refuse(shared, wrong),
            }
        }
    }

    /// Ends the connection for `wrong`.
    pub(crate) fn refuse(&mut self, shared: &Shared, Wrong { on, interface, code, why }: Wrong) {
        shared.seen().refused.push(Refused { interface, code, why: why.clone() });
        self.send_error(on, code, why);
    }

    fn send_error(&mut self, on: u32, code: u32, message: String) {
        let object_id = ObjectId::new(on).unwrap_or(ObjectId::DISPLAY);
        let message = message.into();
        self.tell(1, &wl_display::Event::error { object_id, code, message });
        self.over = true;
    }

    /// Answers the next request, if a whole one has come.
    fn next(&mut self, shared: &mut Shared) -> Result<bool, Wrong> {
        use wl_display::error::{INVALID_METHOD, INVALID_OBJECT};
        let bad = |NotOne(what)| (INVALID_METHOD, what.to_owned());
        let header = match Header::read(&self.bytes) {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(false),
            Err(not) => {
                let (code, why) = bad(not);
                return Err(self.broken(code, why));
            }
        };
        if header.len > LONGEST {
            return Err(self.broken(INVALID_METHOD, format!("a message of {} bytes", header.len)));
        }
        if header.len > self.bytes.len() {
            return Ok(false);
        }
        let message: Vec<_> = self.bytes.drain(..header.len).collect();
        let on = header.object.get();
        let Some(Object { kind, .. }) = self.objects.get(&on).copied() else {
            return Err(self.broken(INVALID_OBJECT, format!("invalid object {on}")));
        };
        let interface = kind.interface();
        let Some(declared) = interface.requests.iter().find(|r| r.opcode == header.opcode) else {
            let why = format!("request {} of {} is not one this compositor has", header.opcode, interface.name);
            return Err(self.broken(INVALID_METHOD, why));
        };
        let name = format!("{}.{}", interface.name, declared.name());
        if self.came.len() < declared.fds() {
            return Err(self.broken(INVALID_METHOD, format!("{name} came without its descriptor")));
        }
        self.objects_exist(&name, declared.args, &message[HEADER..])?;
        *shared.seen().requests.entry(name).or_default() += 1;
        self.answer(shared, on, kind, header.opcode, &message[HEADER..])?;
        if ["destroy", "release"].contains(&declared.name()) {
            self.end(shared, on);
        }
        Ok(true)
    }

    /// Checks that every object a message names is there. Each is an argument of four bytes, and
    /// none of these messages has a longer one before it.
    fn objects_exist(&self, name: &str, args: &[devlib_wayland::wire::Arg], body: &[u8]) -> Done {
        let takes_word = |a: &&devlib_wayland::wire::Arg| a.kind != ArgKind::Fd;
        for (arg, word) in args.iter().filter(takes_word).zip(body.as_chunks::<4>().0) {
            let id = u32::from_ne_bytes(*word);
            let named = match arg.kind {
                ArgKind::Object => true,
                ArgKind::ObjectOrNull => id != 0,
                _ => false,
            };
            if named && !self.objects.contains_key(&id) {
                return Err(self.broken(wl_display::error::INVALID_OBJECT, format!("{name} names object {id}, which is not there")));
            }
        }
        Ok(())
    }

    /// Reads a request of the interface the object is of.
    fn parse<R: Wire>(&self, op: u16, body: &[u8]) -> Result<R, Wrong> {
        R::read(op, body).map_err(|NotOne(what)| self.broken(wl_display::error::INVALID_METHOD, what))
    }

    /// Makes an object of the client's under the number it picked.
    fn make(&mut self, id: NewId, kind: Kind, of: u32) -> Result<u32, Wrong> {
        let id = id.0.get();
        if id >= ObjectId::SERVER || self.objects.contains_key(&id) || id > self.highest + 1 {
            return Err(self.broken(wl_display::error::INVALID_OBJECT, format!("invalid new id {id}")));
        }
        self.highest = self.highest.max(id);
        self.objects.insert(id, Object { kind, of });
        Ok(id)
    }

    /// Forgets an object, and says so where its number is the client's.
    fn end(&mut self, shared: &Shared, on: u32) {
        let Some(Object { kind, .. }) = self.objects.remove(&on) else { return };
        if shared.faults().late_event_after_destroy {
            self.late_event(&shared.kit, on, kind);
        }
        if on < ObjectId::SERVER {
            self.tell(1, &wl_display::Event::delete_id { id: on });
        }
    }

    fn answer(&mut self, shared: &mut Shared, on: u32, kind: Kind, op: u16, body: &[u8]) -> Done {
        match kind {
            Kind::wl_display => match self.parse(op, body)? {
                wl_display::Request::sync { callback } => {
                    let id = self.make(callback, Kind::wl_callback, 0)?;
                    self.tell(id, &wl_callback::Event::done { callback_data: 0 });
                    self.end(shared, id);
                }
                wl_display::Request::get_registry { registry } => {
                    let id = self.make(registry, Kind::wl_registry, 0)?;
                    self.list(shared, id);
                }
            },
            Kind::wl_registry => {
                let wl_registry::Request::bind { name, id } = self.parse(op, body)?;
                self.bind(shared, name, &id)?;
            }
            Kind::wl_compositor => {
                let wl_compositor::Request::create_surface { id } = self.parse(op, body)?;
                let id = self.make(id, Kind::wl_surface, 0)?;
                self.surfaces.insert(id, Surface::default());
            }
            Kind::wp_presentation => {
                if let wp_presentation::Request::feedback { surface, callback } = self.parse(op, body)? {
                    let of = self.kind_of(surface, Kind::wl_surface)?;
                    let id = self.make(callback, Kind::wp_presentation_feedback, of)?;
                    self.surface(of).pending.feedback.push(id);
                }
            }
            Kind::zwp_linux_dmabuf_v1 | Kind::zwp_linux_buffer_params_v1 => self.images(shared, on, kind, op, body)?,
            Kind::wl_buffer => {
                self.pictures.remove(&on);
            }
            Kind::wp_linux_drm_syncobj_timeline_v1 => {
                self.timelines.remove(&on);
            }
            Kind::wl_seat | Kind::wl_keyboard | Kind::wl_pointer | Kind::wp_cursor_shape_manager_v1 | Kind::wp_cursor_shape_device_v1 => self.hand(shared, on, kind, op, body)?,
            Kind::zwp_linux_dmabuf_feedback_v1 | Kind::wl_callback | Kind::wp_presentation_feedback => {}
            _ => self.window(shared, on, kind, op, body)?,
        }
        Ok(())
    }

    /// The number of `id`, an object that must be of `kind`.
    fn kind_of(&self, id: ObjectId, kind: Kind) -> Result<u32, Wrong> {
        let id = id.get();
        match self.objects.get(&id) {
            Some(object) if object.kind == kind => Ok(id),
            _ => Err(self.broken(wl_display::error::INVALID_OBJECT, format!("object {id} is no {}", kind.interface().name))),
        }
    }

    /// The surface numbered `on`; one that is not there has a place of its own that nothing shows.
    fn surface(&mut self, on: u32) -> &mut Surface {
        self.surfaces.entry(on).or_default()
    }

    /// Lists the globals, and three that no client of `devlib-wayland` binds.
    fn list(&mut self, shared: &Shared, registry: u32) {
        let ours = (1..).zip(GLOBALS).map(|(name, kind)| {
            let interface = kind.interface();
            // A compositor may offer more than is spoken here.
            (name, interface.name, interface.version + u32::from(kind == Kind::wl_compositor))
        });
        let absent = [&shared.scene.compositor.absent, &shared.withdrawn];
        let listed: Vec<_> = ours
            .chain([(11, "wl_shm", 2), (12, "wl_output", 4), (13, "wl_subcompositor", 1)])
            .filter(|(_, name, _)| !absent.iter().any(|list| list.iter().any(|a| a == name)))
            .collect();
        for (name, interface, version) in listed {
            let interface = interface.into();
            self.tell(registry, &wl_registry::Event::global { name, interface, version });
        }
    }

    fn bind(&mut self, shared: &Shared, name: u32, id: &Bound) -> Done {
        use wl_display::error::INVALID_OBJECT;
        let at = usize::try_from(name).ok().and_then(|n| n.checked_sub(1));
        let Some(kind) = at.and_then(|at| GLOBALS.get(at)).copied() else {
            return Err(self.broken(INVALID_OBJECT, format!("global {name}, {}, is not one this compositor has", id.interface)));
        };
        let Interface { name: called, version } = Interface::of(kind);
        if called != &*id.interface || id.version == 0 || id.version > version {
            return Err(self.broken(INVALID_OBJECT, format!("global {name} is {called} {version}, and was bound as {} {}", id.interface, id.version)));
        }
        let on = self.make(NewId(id.id), kind, 0)?;
        match kind {
            Kind::wl_seat => self.seat_is(on),
            Kind::wp_presentation => self.tell(on, &wp_presentation::Event::clock_id { clk_id: 1 }),
            _ => {}
        }
        let _ = shared;
        Ok(())
    }

    /// The next moment something is owed whatever the program does: a ping's end.
    pub(crate) fn deadline(&self) -> Option<Timestamp> {
        self.pings.iter().map(|(_, by)| *by).min()
    }

    /// Ends the connection of a program that answered no ping in time.
    pub(crate) fn check_pings(&mut self, shared: &Shared, now: Timestamp) {
        if !self.over && self.pings.iter().any(|(_, by)| *by <= now) {
            let on = self.all(Kind::xdg_wm_base).first().copied().unwrap_or(1);
            let code = devlib_wayland::wire::xdg_wm_base::error::UNRESPONSIVE;
            let wrong = self.wrong(on, code, "a ping was not answered");
            self.refuse(shared, wrong);
        }
    }

    /// Does what a script says on this connection; whether it had anything to do it on.
    pub(crate) fn act(&mut self, shared: &mut Shared, act: &Act, now: Timestamp) -> bool {
        self.now = now;
        match act {
            Act::Ping(within) => {
                let Some(on) = self.all(Kind::xdg_wm_base).first().copied() else { return false };
                let serial = self.serial();
                self.pings.push((serial, now + *within));
                self.tell(on, &devlib_wayland::wire::xdg_wm_base::Event::ping { serial });
            }
            Act::Withdraw(what) => {
                let Some(at) = GLOBALS.iter().position(|k| k.interface().name == what) else { return false };
                let name = u32::try_from(at + 1).unwrap_or(0);
                for registry in self.all(Kind::wl_registry) {
                    self.tell(registry, &wl_registry::Event::global_remove { name });
                }
            }
            Act::Error(refuse) => {
                let named = |o: &Object| o.kind.interface().name == refuse.interface;
                let Some((on, _)) = self.objects.iter().find(|(_, o)| named(o)) else { return false };
                let on = *on;
                self.send_error(on, refuse.code, "said by the scene".into());
            }
            Act::Malformed(how) => return self.malformed(&shared.kit, *how),
            Act::Rescale(scale) => {
                shared.scene.compositor.scale = *scale;
                for on in self.all(Kind::wp_fractional_scale_v1) {
                    self.say_scale(shared, on);
                }
            }
            Act::Focus(_) | Act::Unfocus(_) | Act::Key(_) | Act::Point(_) | Act::PointAway | Act::Click(_) | Act::Press(_) | Act::Lift(_) | Act::Scroll(_) | Act::SeatHas(_) | Act::InputFlood(_) => {
                return self.user(shared, act);
            }
            Act::Resize(_) | Act::Hide(_) | Act::Show(_) | Act::CloseAsked(_) => return self.change(shared, act),
            Act::StopReading(_) | Act::Die(_) => {}
        }
        true
    }

    /// Sends what is no message.
    fn malformed(&mut self, kit: &Kit, how: Malformed) -> bool {
        use devlib_wayland::wire::zwp_linux_dmabuf_feedback_v1::Event;
        let raw = |object: u32, word: u32| [object.to_ne_bytes(), word.to_ne_bytes()].concat();
        let feedback = self.all(Kind::zwp_linux_dmabuf_feedback_v1).first().copied().unwrap_or(1);
        match how {
            Malformed::ShortLength => self.out.extend(raw(1, 4 << 16)),
            Malformed::UnknownOpcode => self.out.extend(raw(1, 8 << 16 | 99)),
            Malformed::UnknownObject => self.out.extend(raw(0x00ab_cdef, 8 << 16)),
            Malformed::NoDescriptor => {
                let size = u32::try_from(table().len()).unwrap_or(0);
                self.tell(feedback, &Event::format_table { fd: devlib_wayland::wire::Fd, size });
            }
            Malformed::ExtraDescriptors => {
                let at = self.out.len();
                self.out_fds.extend((0..40).map(|_| (at, kit.file(c"extra", b"extra"))));
                self.tell(1, &wl_display::Event::delete_id { id: 0x00ff_ffff });
            }
            Malformed::TableIndex => {
                let indices = 9999_u16.to_ne_bytes().into();
                self.tell(feedback, &Event::tranche_formats { indices });
                self.tell(feedback, &Event::tranche_done {});
                self.tell(feedback, &Event::done {});
            }
        }
        true
    }

    /// One more event about an object the program has destroyed, as one that was on its way.
    fn late_event(&mut self, kit: &Kit, on: u32, kind: Kind) {
        use devlib_wayland::wire::{wl_buffer, xdg_surface, xdg_toplevel};
        match kind {
            Kind::wl_keyboard => self.send_keymap(kit, on, "late"),
            Kind::xdg_toplevel => self.tell(on, &xdg_toplevel::Event::close {}),
            Kind::xdg_surface => self.tell(on, &xdg_surface::Event::configure { serial: 1 }),
            Kind::wl_buffer => self.tell(on, &wl_buffer::Event::release {}),
            _ => {}
        }
    }
}

/// A global as it is listed.
struct Interface {
    name: &'static str,
    version: u32,
}

impl Interface {
    const fn of(kind: Kind) -> Self {
        let interface = kind.interface();
        Self {
            name: interface.name,
            version: interface.version,
        }
    }
}
