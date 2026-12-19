//! Windows: the surface, its role, its sizes, and what a commit may hold.

use core::{mem, time::Duration};
use std::{collections::VecDeque, sync::Arc};

use devlib_wayland::wire::{
    Fixed, Kind, ObjectId, wl_surface, wp_fractional_scale_manager_v1, wp_fractional_scale_v1, wp_linux_drm_syncobj_manager_v1, wp_linux_drm_syncobj_surface_v1, wp_viewport, wp_viewporter,
    xdg_surface, xdg_toplevel, xdg_wm_base, zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use worldports::Timestamp;

use super::{Done, Peer, Shared, Wrong, screen::Commit};
use crate::{
    kit::Point,
    scene::{Act, State, TitleBar},
};

/// The errors of interfaces whose numbers the client has no use for, from the protocols' XML.
mod code {
    pub(super) const SURFACE_INVALID_OFFSET: u32 = 3;
    pub(super) const SURFACE_DEFUNCT_ROLE_OBJECT: u32 = 4;
    pub(super) const SYNCOBJ_SURFACE_EXISTS: u32 = 0;
    pub(super) const SYNCOBJ_INVALID_TIMELINE: u32 = 1;
    pub(super) const VIEWPORT_EXISTS: u32 = 0;
    pub(super) const FRACTIONAL_SCALE_EXISTS: u32 = 0;
    pub(super) const DECORATION_UNCONFIGURED_BUFFER: u32 = 0;
    pub(super) const DECORATION_ALREADY_CONSTRUCTED: u32 = 1;
    pub(super) const DECORATION_ORPHANED: u32 = 2;
    pub(super) const DECORATION_INVALID_MODE: u32 = 3;
}

/// How long after a restore the fault `stale_restore` comes, as the panel there grows and settles:
/// between the 23 and the 36 ms seen, and about 900 ms.
const STALE: [Duration; 2] = [Duration::from_millis(30), Duration::from_millis(900)];

/// What a surface was told since its last commit.
#[derive(Debug, Default)]
pub(super) struct Pending {
    /// The buffer attached, or none on purpose.
    attached: Option<Option<u32>>,
    damage: u32,
    acquire: Option<(u32, Point)>,
    release: Option<(u32, Point)>,
    pub(super) feedback: Vec<u32>,
    callbacks: Vec<u32>,
}

/// A size said to a window, until it answers.
#[derive(Clone, Copy, Debug)]
struct Said {
    serial: u32,
    size: [i32; 2],
    maximised: bool,
}

/// What a window's user, or the window, made of it.
#[derive(Clone, Debug, Default)]
pub(super) struct Standing {
    pub(super) size: [i32; 2],
    pub(super) states: Vec<State>,
    pub(super) hidden: bool,
    pub(super) active: bool,
}

/// One surface, with the objects that make it a window.
#[derive(Debug, Default)]
pub(super) struct Surface {
    pub(super) app: String,
    pub(super) xdg: u32,
    pub(super) toplevel: u32,
    decoration: u32,
    sync: u32,
    viewport: u32,
    scale: u32,
    pub(super) pending: Pending,
    limits: [[i32; 2]; 2],
    part: Option<[i32; 4]>,
    shown_at: Option<[i32; 2]>,
    /// Sizes said and not answered, oldest first, and the last that was.
    said: Vec<Said>,
    answered: Option<Said>,
    /// The first commit came, and was answered with a size.
    opened: bool,
    pub(super) standing: Standing,
    /// The size it had before it was maximised.
    normal: [i32; 2],
    /// The size it was last told, if it was told one.
    told: Option<[i32; 2]>,
    /// The size it shows now, in its own units.
    pub(super) size: [i32; 2],
    /// Commits that are not on the screen yet, oldest first.
    pub(super) queue: VecDeque<Commit>,
    pub(super) mapped: bool,
    /// What is told at a refresh.
    pub(super) feedback: Vec<u32>,
    pub(super) callbacks: Vec<u32>,
    pub(super) told_hidden: Timestamp,
    /// When the size of its last picture is told again: the fault `stale_restore`.
    pub(super) stale_at: Vec<Timestamp>,
}

impl Peer {
    pub(super) fn window(&mut self, shared: &mut Shared, on: u32, kind: Kind, op: u16, body: &[u8]) -> Done {
        let of = self.objects.get(&on).map_or(0, |o| o.of);
        match kind {
            Kind::wl_surface => self.surface_told(shared, on, &self.parse(op, body)?),
            Kind::xdg_wm_base => self.wm_base(on, &self.parse(op, body)?),
            Kind::xdg_surface => self.xdg(on, of, &self.parse(op, body)?),
            Kind::xdg_toplevel => self.toplevel(shared, on, of, self.parse(op, body)?),
            Kind::zxdg_decoration_manager_v1 => {
                let zxdg_decoration_manager_v1::Request::get_toplevel_decoration { id, toplevel } = self.parse(op, body)? else {
                    return Ok(());
                };
                let toplevel = self.kind_of(toplevel, Kind::xdg_toplevel)?;
                let of = self.objects[&toplevel].of;
                let id = self.make(id, Kind::zxdg_toplevel_decoration_v1, of)?;
                let surface = self.surface(of);
                if surface.decoration != 0 {
                    return Err(self.wrong(id, code::DECORATION_ALREADY_CONSTRUCTED, "a second title bar of one window"));
                }
                if surface.pending.attached.flatten().is_some() {
                    return Err(self.wrong(id, code::DECORATION_UNCONFIGURED_BUFFER, "a title bar after a picture"));
                }
                surface.decoration = id;
                Ok(())
            }
            Kind::zxdg_toplevel_decoration_v1 => match self.parse(op, body)? {
                zxdg_toplevel_decoration_v1::Request::set_mode { mode } => {
                    use zxdg_toplevel_decoration_v1::mode::{CLIENT_SIDE, SERVER_SIDE};
                    if ![CLIENT_SIDE, SERVER_SIDE].contains(&mode) {
                        return Err(self.wrong(on, code::DECORATION_INVALID_MODE, format!("title bar mode {mode}")));
                    }
                    let mode = if shared.scene.compositor.title_bar == TitleBar::Granted { mode } else { CLIENT_SIDE };
                    self.tell(on, &zxdg_toplevel_decoration_v1::Event::configure { mode });
                    if self.surface(of).opened {
                        self.configure(shared, of);
                    }
                    Ok(())
                }
                zxdg_toplevel_decoration_v1::Request::destroy {} => {
                    self.surface(of).decoration = 0;
                    Ok(())
                }
            },
            Kind::wp_linux_drm_syncobj_manager_v1 | Kind::wp_linux_drm_syncobj_surface_v1 => self.sync(shared, on, of, kind, op, body),
            Kind::wp_viewporter => {
                let wp_viewporter::Request::get_viewport { id, surface } = self.parse(op, body)? else {
                    return Ok(());
                };
                let of = self.kind_of(surface, Kind::wl_surface)?;
                if self.surface(of).viewport != 0 {
                    return Err(self.wrong(on, code::VIEWPORT_EXISTS, "a second viewport of one surface"));
                }
                self.surface(of).viewport = self.make(id, Kind::wp_viewport, of)?;
                Ok(())
            }
            Kind::wp_viewport => self.viewport(on, of, &self.parse(op, body)?),
            Kind::wp_fractional_scale_manager_v1 => {
                let wp_fractional_scale_manager_v1::Request::get_fractional_scale { id, surface } = self.parse(op, body)? else {
                    return Ok(());
                };
                let of = self.kind_of(surface, Kind::wl_surface)?;
                if self.surface(of).scale != 0 {
                    return Err(self.wrong(on, code::FRACTIONAL_SCALE_EXISTS, "a second scale of one surface"));
                }
                let id = self.make(id, Kind::wp_fractional_scale_v1, of)?;
                self.surface(of).scale = id;
                self.say_scale(shared, id);
                Ok(())
            }
            Kind::wp_fractional_scale_v1 => {
                self.surface(of).scale = 0;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn say_scale(&mut self, shared: &Shared, on: u32) {
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a monitor's scale is a few units")]
        let scale = (shared.scene.compositor.scale * 120.0).round() as u32;
        self.tell(on, &wp_fractional_scale_v1::Event::preferred_scale { scale });
    }

    fn wm_base(&mut self, on: u32, request: &xdg_wm_base::Request) -> Done {
        use xdg_wm_base::error;
        match *request {
            xdg_wm_base::Request::get_xdg_surface { id, surface } => {
                let of = self.kind_of(surface, Kind::wl_surface)?;
                let there = self.surface(of);
                let (xdg, used) = (there.xdg, there.mapped || !there.queue.is_empty() || there.pending.attached.flatten().is_some());
                if xdg != 0 {
                    return Err(self.wrong(on, error::ROLE, "a second role of one surface"));
                }
                if used {
                    return Err(self.wrong(on, error::INVALID_SURFACE_STATE, "a role after a picture"));
                }
                self.surface(of).xdg = self.make(id, Kind::xdg_surface, of)?;
            }
            xdg_wm_base::Request::pong { serial } => self.pings.retain(|(s, _)| *s != serial),
            xdg_wm_base::Request::destroy {} => {
                if !self.all(Kind::xdg_surface).is_empty() {
                    return Err(self.wrong(on, error::DEFUNCT_SURFACES, "its surfaces are still there"));
                }
            }
        }
        Ok(())
    }

    fn xdg(&mut self, on: u32, of: u32, request: &xdg_surface::Request) -> Done {
        use xdg_surface::error;
        let surface = self.surface(of);
        match *request {
            xdg_surface::Request::get_toplevel { id } => {
                if surface.toplevel != 0 {
                    return Err(self.wrong(on, error::ALREADY_CONSTRUCTED, "a second window of one surface"));
                }
                self.surface(of).toplevel = self.make(id, Kind::xdg_toplevel, of)?;
            }
            xdg_surface::Request::ack_configure { serial } => {
                if surface.toplevel == 0 {
                    return Err(self.wrong(on, error::NOT_CONSTRUCTED, "an answer before there is a window"));
                }
                let Some(at) = surface.said.iter().position(|said| said.serial == serial) else {
                    return Err(self.wrong(on, error::INVALID_SERIAL, format!("an answer to configure {serial}, which was not said or was answered")));
                };
                surface.answered = surface.said.drain(..=at).next_back();
            }
            xdg_surface::Request::destroy {} => {
                if surface.toplevel != 0 {
                    return Err(self.wrong(on, error::DEFUNCT_ROLE_OBJECT, "its window is still there"));
                }
                surface.xdg = 0;
            }
        }
        Ok(())
    }

    fn toplevel(&mut self, shared: &mut Shared, on: u32, of: u32, request: xdg_toplevel::Request) -> Done {
        use xdg_toplevel::Request;
        let surface = self.surface(of);
        match request {
            Request::set_app_id { app_id } => surface.app = app_id.into(),
            Request::set_title { .. } => {}
            Request::set_min_size { width, height } => surface.limits[0] = [width, height],
            Request::set_max_size { width, height } => surface.limits[1] = [width, height],
            Request::set_maximized {} => self.become_of(shared, of, Some(State::Maximised)),
            Request::set_fullscreen { .. } => self.become_of(shared, of, Some(State::Fullscreen)),
            Request::unset_maximized {} | Request::unset_fullscreen {} => self.become_of(shared, of, None),
            Request::set_minimized {} => self.hide(shared, of, true),
            Request::r#move { serial, .. } => self.grab(of, serial, 0),
            Request::resize { serial, edges, .. } => {
                if ![0, 1, 2, 4, 5, 6, 8, 9, 10].contains(&edges) {
                    return Err(self.wrong(on, xdg_toplevel::error::INVALID_RESIZE_EDGE, format!("edge {edges}")));
                }
                self.grab(of, serial, edges);
            }
            Request::destroy {} => {
                let decoration = surface.decoration;
                if decoration != 0 {
                    return Err(self.wrong(decoration, code::DECORATION_ORPHANED, "its window is destroyed first"));
                }
                surface.toplevel = 0;
            }
        }
        Ok(())
    }

    /// Gives a window the monitor's size and the state, or back what it had.
    fn become_of(&mut self, shared: &Shared, of: u32, state: Option<State>) {
        let now = self.now;
        let surface = self.surface(of);
        let was = !surface.standing.states.is_empty();
        if state.is_some() {
            if !was {
                // As `cosmic-comp`: maximising remembers the picture's size, and fullscreen the size told.
                let told = surface.told.filter(|_| state == Some(State::Fullscreen) && shared.faults().stale_restore);
                surface.normal = told.unwrap_or(surface.size);
            }
            surface.standing.size = shared.scene.compositor.screen.map(u32::cast_signed);
        } else if was {
            surface.standing.size = surface.normal;
            surface.stale_at = if shared.faults().stale_restore { STALE.map(|after| now + after).into() } else { Vec::new() };
        }
        surface.standing.states = state.into_iter().collect();
        if surface.opened {
            self.configure(shared, of);
        }
    }

    fn hide(&mut self, shared: &Shared, of: u32, hidden: bool) {
        let now = self.now;
        let surface = self.surface(of);
        surface.standing.hidden = hidden;
        surface.told_hidden = now;
        if surface.opened {
            self.configure(shared, of);
        }
    }

    /// Says a window's size and states.
    pub(super) fn configure(&mut self, shared: &Shared, of: u32) {
        use xdg_toplevel::{Event, state};
        let serial = self.serial();
        let Surface { toplevel, xdg, ref standing, .. } = *self.surface(of);
        let Standing { size, ref states, hidden, active } = *standing;
        let maximised = states.contains(&State::Maximised);
        let tiled: &[u32] = if shared.scene.compositor.all_tiled {
            &[state::TILED_LEFT, state::TILED_RIGHT, state::TILED_TOP, state::TILED_BOTTOM]
        } else {
            &[]
        };
        let said = states.iter().map(|s| s.code()).chain(active.then_some(state::ACTIVATED)).chain(hidden.then_some(state::SUSPENDED));
        let states = said.chain(tiled.iter().copied()).flat_map(u32::to_ne_bytes).collect();
        let surface = self.surface(of);
        surface.said.push(Said { serial, size, maximised });
        if size != [0, 0] {
            surface.told = Some(size);
        }
        let [width, height] = size;
        self.tell(toplevel, &Event::configure { width, height, states });
        self.tell(xdg, &xdg_surface::Event::configure { serial });
    }

    fn viewport(&mut self, on: u32, of: u32, request: &wp_viewport::Request) -> Done {
        use wp_viewport::{Request, error};
        if !matches!(request, Request::destroy {}) && !self.surfaces.contains_key(&of) {
            return Err(self.wrong(on, error::NO_SURFACE, "its surface is gone"));
        }
        let none = Fixed::MINUS_ONE.0;
        match *request {
            Request::set_source { x, y, width, height } => {
                let part = [x.0, y.0, width.0, height.0];
                if part != [none; 4] && (part[0] < 0 || part[1] < 0 || part[2] <= 0 || part[3] <= 0) {
                    return Err(self.wrong(on, error::BAD_VALUE, format!("the part {:?}", part.map(pixels))));
                }
                self.surface(of).part = (part != [none; 4]).then_some(part);
            }
            Request::set_destination { width, height } => {
                let size = [width, height];
                if size != [-1; 2] && (width <= 0 || height <= 0) {
                    return Err(self.wrong(on, error::BAD_VALUE, format!("the size {size:?}")));
                }
                self.surface(of).shown_at = (size != [-1; 2]).then_some(size);
            }
            Request::destroy {} => {
                if let Some(surface) = self.surfaces.get_mut(&of) {
                    surface.viewport = 0;
                    (surface.part, surface.shown_at) = (None, None);
                }
            }
        }
        Ok(())
    }

    fn sync(&mut self, shared: &Shared, on: u32, of: u32, kind: Kind, op: u16, body: &[u8]) -> Done {
        if kind == Kind::wp_linux_drm_syncobj_manager_v1 {
            match self.parse(op, body)? {
                wp_linux_drm_syncobj_manager_v1::Request::get_surface { id, surface } => {
                    let of = self.kind_of(surface, Kind::wl_surface)?;
                    if self.surface(of).sync != 0 {
                        return Err(self.wrong(on, code::SYNCOBJ_SURFACE_EXISTS, "explicit sync of one surface twice"));
                    }
                    self.surface(of).sync = self.make(id, Kind::wp_linux_drm_syncobj_surface_v1, of)?;
                }
                wp_linux_drm_syncobj_manager_v1::Request::import_timeline { id, .. } => {
                    let fd = self.came.pop_front();
                    let Some(timeline) = fd.and_then(|fd| shared.kit.timeline(&fd)) else {
                        return Err(self.wrong(on, code::SYNCOBJ_INVALID_TIMELINE, "a descriptor that is no timeline"));
                    };
                    let id = self.make(id, Kind::wp_linux_drm_syncobj_timeline_v1, 0)?;
                    self.timelines.insert(id, Arc::new(timeline));
                }
                wp_linux_drm_syncobj_manager_v1::Request::destroy {} => {}
            }
            return Ok(());
        }
        use wp_linux_drm_syncobj_surface_v1::{Request, error};
        let gone = !self.surfaces.contains_key(&of);
        let point = |peer: &Self, timeline: ObjectId, hi: u32, lo: u32| {
            if gone {
                return Err(peer.wrong(on, error::NO_SURFACE, "its surface is gone"));
            }
            let id = peer.kind_of(timeline, Kind::wp_linux_drm_syncobj_timeline_v1)?;
            let on = Arc::clone(&peer.timelines[&id]);
            Ok((
                id,
                Point {
                    on,
                    at: u64::from(hi) << 32 | u64::from(lo),
                },
            ))
        };
        match self.parse(op, body)? {
            Request::set_acquire_point { timeline, point_hi, point_lo } => {
                self.surface(of).pending.acquire = Some(point(self, timeline, point_hi, point_lo)?);
            }
            Request::set_release_point { timeline, point_hi, point_lo } => {
                self.surface(of).pending.release = Some(point(self, timeline, point_hi, point_lo)?);
            }
            Request::destroy {} => {
                if let Some(surface) = self.surfaces.get_mut(&of) {
                    surface.sync = 0;
                }
            }
        }
        Ok(())
    }

    fn surface_told(&mut self, shared: &mut Shared, on: u32, request: &wl_surface::Request) -> Done {
        match *request {
            wl_surface::Request::attach { buffer, x, y } => {
                if (x, y) != (0, 0) {
                    return Err(self.wrong(on, code::SURFACE_INVALID_OFFSET, format!("a buffer attached at {x}, {y}")));
                }
                let buffer = buffer.map(|b| self.kind_of(b, Kind::wl_buffer)).transpose()?;
                let surface = self.surface(on);
                surface.pending.attached = Some(buffer);
                let (xdg, configured) = (surface.xdg, surface.answered.is_some());
                if buffer.is_some() && xdg != 0 && !configured {
                    return Err(self.wrong(xdg, xdg_surface::error::UNCONFIGURED_BUFFER, "a picture before the first size was answered"));
                }
            }
            wl_surface::Request::damage_buffer { .. } => self.surface(on).pending.damage += 1,
            wl_surface::Request::frame { callback } => {
                let id = self.make(callback, Kind::wl_callback, on)?;
                self.surface(on).pending.callbacks.push(id);
            }
            wl_surface::Request::commit {} => return self.commit(shared, on),
            wl_surface::Request::destroy {} => {
                if self.surface(on).xdg != 0 {
                    return Err(self.wrong(on, code::SURFACE_DEFUNCT_ROLE_OBJECT, "its role is still there"));
                }
                self.gone(shared, on);
            }
        }
        Ok(())
    }

    fn commit(&mut self, shared: &mut Shared, on: u32) -> Done {
        let surface = self.surface(on);
        let pending = mem::take(&mut surface.pending);
        let &mut Surface { xdg, toplevel, sync, limits, .. } = surface;
        if xdg != 0 && toplevel == 0 {
            return Err(self.wrong(xdg, xdg_surface::error::NOT_CONSTRUCTED, "a commit before there is a window"));
        }
        let [least, most] = limits;
        let crossed = |at: usize| least[at] < 0 || most[at] < 0 || (most[at] != 0 && least[at] > most[at]);
        if crossed(0) || crossed(1) {
            return Err(self.wrong(toplevel, xdg_toplevel::error::INVALID_SIZE, format!("limits from {least:?} to {most:?}")));
        }
        let picture = pending.attached.flatten();
        self.points_fit(sync, picture.is_some(), &pending)?;
        let attached = match (pending.attached, picture) {
            (None, _) => None,
            (Some(_), None) => Some(None),
            (Some(_), Some(buffer)) => {
                let Some(held) = self.hold(shared, on, buffer, &pending)? else {
                    return Err(self.broken(devlib_wayland::wire::wl_display::error::INVALID_OBJECT, "the buffer was destroyed before the commit"));
                };
                Some(Some(held))
            }
        };
        let nothing = attached.is_none();
        let Pending { feedback, callbacks, .. } = pending;
        let surface = self.surface(on);
        surface.queue.push_back(Commit { attached, feedback, callbacks });
        if nothing && toplevel != 0 && !surface.opened {
            surface.opened = true;
            let compositor = &shared.scene.compositor;
            surface.standing.size = if surface.standing.states.is_empty() { compositor.first_size } else { compositor.screen }.map(u32::cast_signed);
            let [width, height] = compositor.screen.map(u32::cast_signed);
            self.tell(toplevel, &xdg_toplevel::Event::configure_bounds { width, height });
            let capabilities = [1_u32, 2, 3, 4].into_iter().flat_map(u32::to_ne_bytes).collect();
            self.tell(toplevel, &xdg_toplevel::Event::wm_capabilities { capabilities });
            self.configure(shared, on);
        }
        Ok(())
    }

    /// Checks the points of a commit: both with a picture, and none without.
    fn points_fit(&self, sync: u32, picture: bool, pending: &Pending) -> Done {
        use wp_linux_drm_syncobj_surface_v1::error;
        let wrong = |code, why: &str| Err(self.wrong(sync, code, why));
        match (picture, &pending.acquire, &pending.release) {
            (false, None, None) => Ok(()),
            (false, ..) => wrong(error::NO_BUFFER, "a point with no picture"),
            // Without explicit sync a picture has no points, and this compositor gives none back.
            (true, None, _) if sync == 0 => Err(self.broken(devlib_wayland::wire::wl_display::error::IMPLEMENTATION, "this compositor takes pictures with explicit sync only")),
            (true, None, _) => wrong(error::NO_ACQUIRE_POINT, "a picture with no acquire point"),
            (true, _, None) => wrong(error::NO_RELEASE_POINT, "a picture with no release point"),
            (true, Some((a, acquire)), Some((r, release))) if a == r && acquire.at >= release.at => wrong(error::CONFLICTING_POINTS, "the release point is not after the acquire point"),
            _ => Ok(()),
        }
    }

    /// Takes a picture on loan, once its size is found to be one the window may have: its number.
    fn hold(&mut self, shared: &mut Shared, on: u32, buffer: u32, pending: &Pending) -> Result<Option<u32>, Wrong> {
        use wp_viewport::error;
        let Some(picture) = self.pictures.get(&buffer).cloned() else { return Ok(None) };
        let &mut Surface {
            part,
            shown_at,
            viewport,
            answered,
            ref app,
            ..
        } = self.surface(on);
        let app = app.clone();
        let whole = |n: i32| n % 256 == 0;
        if let Some([x, y, across, down]) = part {
            let [width, height] = picture.size.map(i64::from);
            if i64::from(x) + i64::from(across) > width * 256 || i64::from(y) + i64::from(down) > height * 256 {
                return Err(self.wrong(viewport, error::OUT_OF_BUFFER, "the part is not within the picture"));
            }
            if shown_at.is_none() && !(whole(across) && whole(down)) {
                return Err(self.wrong(viewport, error::BAD_SIZE, "a part of no whole size, and no size to show it at"));
            }
        }
        let size = shown_at.or(part.map(|[_, _, across, down]| [across / 256, down / 256])).unwrap_or(picture.size);
        if let Some(said) = answered.filter(|said| said.maximised && said.size != size) {
            let on = self.all(Kind::xdg_wm_base).first().copied().unwrap_or(1);
            let why = format!("a maximised window of {size:?}, which was given {:?}", said.size);
            return Err(self.wrong(on, xdg_wm_base::error::INVALID_SURFACE_STATE, why));
        }
        let surface = self.surface(on);
        surface.size = size;
        // A window that was asked for nothing has the size it gave itself.
        if surface.said.is_empty() && surface.standing.states.is_empty() {
            surface.standing.size = size;
        }
        let (Some((_, acquire)), Some((_, release))) = (&pending.acquire, &pending.release) else {
            return Ok(None);
        };
        let part = part.map(|p| p.map(pixels));
        let frame = super::screen::Shows {
            app,
            size,
            part,
            damage: pending.damage,
        };
        Ok(Some(self.lend(shared, on, picture, (acquire.clone(), release.clone()), frame)))
    }

    /// Does what a script says of a window; whether the window was there.
    pub(super) fn change(&mut self, shared: &Shared, act: &Act) -> bool {
        let app = match act {
            Act::Resize(resize) => resize.on.as_deref(),
            Act::Hide(app) | Act::Show(app) | Act::CloseAsked(app) => Some(app.as_str()),
            _ => None,
        };
        let Some(of) = self.named(app) else { return false };
        match act {
            Act::Resize(resize) => {
                let surface = self.surface(of);
                surface.standing.size = resize.to.map(u32::cast_signed);
                surface.standing.states.clone_from(&resize.states);
                self.configure(shared, of);
            }
            Act::Hide(_) => self.hide(shared, of, true),
            Act::Show(_) => self.hide(shared, of, false),
            _ => {
                let toplevel = self.surface(of).toplevel;
                self.tell(toplevel, &xdg_toplevel::Event::close {});
            }
        }
        true
    }

    /// The window of `app`; the one the pointer is over, or the first, where none is named.
    pub(super) fn named(&self, app: Option<&str>) -> Option<u32> {
        let open = |s: &Surface| s.toplevel != 0 && s.opened;
        let over = self.hands.over().filter(|of| app.is_none() && self.surfaces.get(of).is_some_and(open));
        over.or_else(|| self.surfaces.iter().find(|(_, s)| open(s) && app.is_none_or(|app| s.app == app)).map(|(of, _)| *of))
    }

    /// Forgets that a window was open: the next commit with no picture opens it again.
    pub(super) fn unmapped(&mut self, of: u32) {
        let surface = self.surface(of);
        if surface.mapped {
            surface.mapped = false;
            surface.opened = false;
            surface.answered = None;
            surface.said.clear();
            surface.limits = [[0; 2]; 2];
            surface.standing = Standing::default();
            self.hands_off(of);
        }
    }
}

/// A fixed-point number of the protocol in pixels.
fn pixels(n: i32) -> f64 {
    f64::from(n) / 256.0
}
