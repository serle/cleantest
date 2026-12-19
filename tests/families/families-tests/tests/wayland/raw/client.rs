//! A client that writes what it is told: [`Raw`].

use cleantest_contract::SimWorld;
use devlib_wayland::{
    Fourcc,
    wire::{
        self, Bound, HEADER, Header, Kind, NewId, ObjectId, Wire, wl_compositor, wl_display, wl_registry, wl_surface, wp_linux_drm_syncobj_manager_v1, wp_linux_drm_syncobj_surface_v1, wp_viewporter,
        xdg_surface, xdg_wm_base, zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1, zxdg_decoration_manager_v1,
    },
};
use worldports::{AsDescriptor, DmaBuf, FdOf, Interest, MemfdFlags, Seals, Timestamp, prelude::*};

type NetPart = <SimWorld as World>::Net;
type Socket = <NetPart as Net>::UnixStream;

const DISPLAY: ObjectId = ObjectId::DISPLAY;
const MEMORY: usize = 64 * 4096;

/// A client of one window, and the numbers of its objects.
pub(super) struct Raw {
    w: SimWorld,
    socket: Socket,
    came: Vec<u8>,
    pub(super) last: u32,
    globals: Vec<(String, u32, u32)>,
    /// The newest size said, the image made, and the error that ended the connection.
    pub(super) configured: Option<u32>,
    pub(super) buffer: Option<ObjectId>,
    pub(super) error: Option<u32>,
    pub(super) over: bool,
    memory: DmaBuf<FdOf<SimWorld>>,
    pub(super) compositor: ObjectId,
    pub(super) base: ObjectId,
    pub(super) surface: ObjectId,
    pub(super) xdg: ObjectId,
    pub(super) toplevel: ObjectId,
    pub(super) params: ObjectId,
    pub(super) sync: ObjectId,
    pub(super) timeline: ObjectId,
}

impl Raw {
    /// A client with a surface that has no role.
    pub(super) fn connect(w: &SimWorld) -> Self {
        let os = w.os();
        let file = os.memfd_create(c"picture", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("a memfd");
        w.fs().set_len(&file, MEMORY as u64).expect("its size");
        os.add_seals(&file, Seals::SHRINK).expect("sealed");
        let memory = os.udmabuf_create(&file, 0..MEMORY).expect("a dma-buf");
        let path = "/run/user/1000/wayland-1".as_ref();
        let socket = w.net().unix_stream_connect(path, &[]).expect("a compositor").expect("at once");
        let mut raw = Self {
            w: w.clone(),
            socket,
            came: Vec::new(),
            last: 1,
            globals: Vec::new(),
            configured: None,
            buffer: None,
            error: None,
            over: false,
            memory,
            compositor: DISPLAY,
            base: DISPLAY,
            surface: DISPLAY,
            xdg: DISPLAY,
            toplevel: DISPLAY,
            params: DISPLAY,
            sync: DISPLAY,
            timeline: DISPLAY,
        };
        let registry = raw.new_id();
        raw.send(DISPLAY, &wl_display::Request::get_registry { registry });
        raw.settle();
        raw.compositor = raw.bind(Kind::wl_compositor);
        raw.base = raw.bind(Kind::xdg_wm_base);
        raw.surface = raw.new_surface();
        raw
    }

    /// A client with a window that may show a picture, and one picture of 32 by 32.
    pub(super) fn with_window(w: &SimWorld) -> Self {
        let mut raw = Self::connect(w);
        raw.role();
        raw.commit();
        raw.settle();
        let serial = raw.configured.expect("a first size");
        raw.send(raw.xdg, &xdg_surface::Request::ack_configure { serial });
        raw.picture();
        raw
    }

    pub(super) fn role(&mut self) {
        let id = self.new_id();
        self.xdg = id.0;
        self.send(self.base, &xdg_wm_base::Request::get_xdg_surface { id, surface: self.surface });
        let id = self.new_id();
        self.toplevel = id.0;
        self.send(self.xdg, &xdg_surface::Request::get_toplevel { id });
    }

    pub(super) fn picture(&mut self) {
        self.planes();
        self.plane(0, 0, 0);
        self.create([32, 32], Fourcc::XRGB8888);
        self.settle();
    }

    pub(super) fn new_id(&mut self) -> NewId {
        self.last += 1;
        NewId(ObjectId::new(self.last).expect("a number"))
    }

    pub(super) fn send(&self, on: ObjectId, request: &impl Wire) {
        self.send_with(on, request, &[]);
    }

    /// Sends a request whose descriptor is the picture's memory.
    pub(super) fn send_memory(&self, on: ObjectId, request: &impl Wire) {
        self.send_with(on, request, &[self.memory.descriptor()]);
    }

    fn send_with(&self, on: ObjectId, request: &impl Wire, fds: &[&(dyn AsDescriptor<NetPart> + Sync)]) {
        let mut bytes = Vec::new();
        request.write(on, &mut bytes);
        self.bytes(&bytes, fds);
    }

    /// A connection that has ended takes no more, which the case then shows.
    fn bytes(&self, bytes: &[u8], fds: &[&(dyn AsDescriptor<NetPart> + Sync)]) {
        let _ = self.w.net().unix_stream_send_fds(&self.socket, fds, bytes);
    }

    /// Sends a message header for the display with this length and request, and nothing more.
    pub(super) fn header(self, word: u32) -> Self {
        self.bytes(&[1_u32.to_ne_bytes(), word.to_ne_bytes()].concat(), &[]);
        self
    }

    pub(super) fn bind(&mut self, kind: Kind) -> ObjectId {
        self.bind_as(kind, |offered| offered.min(kind.interface().version))
    }

    pub(super) fn bind_as(&mut self, kind: Kind, version: impl FnOnce(u32) -> u32) -> ObjectId {
        let interface = kind.interface().name;
        let (_, name, offered) = self.globals.iter().find(|(i, ..)| i == interface).cloned().expect("offered");
        let NewId(on) = self.new_id();
        let id = Bound {
            interface: interface.into(),
            version: version(offered),
            id: on,
        };
        self.send(ObjectId::new(2).expect("the registry"), &wl_registry::Request::bind { name, id });
        on
    }

    pub(super) fn new_surface(&mut self) -> ObjectId {
        let id = self.new_id();
        self.send(self.compositor, &wl_compositor::Request::create_surface { id });
        id.0
    }

    pub(super) fn commit(&self) {
        self.send(self.surface, &wl_surface::Request::commit {});
    }

    pub(super) fn attach(&self) {
        let buffer = self.buffer;
        self.send(self.surface, &wl_surface::Request::attach { buffer, x: 0, y: 0 });
    }

    /// Begins an image.
    pub(super) fn planes(&mut self) {
        let dmabuf = self.bind(Kind::zwp_linux_dmabuf_v1);
        let params_id = self.new_id();
        self.params = params_id.0;
        self.send(dmabuf, &zwp_linux_dmabuf_v1::Request::create_params { params_id });
    }

    pub(super) const fn add(plane_idx: u32, offset: u32, modifier_lo: u32) -> zwp_linux_buffer_params_v1::Request {
        zwp_linux_buffer_params_v1::Request::add {
            fd: wire::Fd,
            plane_idx,
            offset,
            stride: 128,
            modifier_hi: 0,
            modifier_lo,
        }
    }

    pub(super) fn plane(&self, at: u32, offset: u32, modifier: u32) {
        self.send_memory(self.params, &Self::add(at, offset, modifier));
    }

    pub(super) fn create(&self, [width, height]: [i32; 2], Fourcc(format): Fourcc) {
        self.send(self.params, &zwp_linux_buffer_params_v1::Request::create { width, height, format, flags: 0 });
    }

    /// Explicit sync of the surface, and a timeline: the manager.
    pub(super) fn explicit(&mut self) -> ObjectId {
        let manager = self.bind(Kind::wp_linux_drm_syncobj_manager_v1);
        let id = self.new_id();
        self.sync = id.0;
        self.send(manager, &wp_linux_drm_syncobj_manager_v1::Request::get_surface { id, surface: self.surface });
        let os = self.w.os();
        let timeline = os.syncobj_create("/dev/dri/renderD128".as_ref(), false).expect("a timeline");
        let file = os.syncobj_export(&timeline).expect("its descriptor").into_descriptor();
        let id = self.new_id();
        self.timeline = id.0;
        let import = wp_linux_drm_syncobj_manager_v1::Request::import_timeline { id, fd: wire::Fd };
        self.send_with(manager, &import, &[&file]);
        manager
    }

    pub(super) fn points(&self, acquire: u32, release: u32) {
        use wp_linux_drm_syncobj_surface_v1::Request;
        let (timeline, point_hi) = (self.timeline, 0);
        self.send(
            self.sync,
            &Request::set_acquire_point {
                timeline,
                point_hi,
                point_lo: acquire,
            },
        );
        self.send(
            self.sync,
            &Request::set_release_point {
                timeline,
                point_hi,
                point_lo: release,
            },
        );
    }

    pub(super) fn viewport(&mut self) -> ObjectId {
        let viewporter = self.bind(Kind::wp_viewporter);
        let id = self.new_id();
        self.send(viewporter, &wp_viewporter::Request::get_viewport { id, surface: self.surface });
        id.0
    }

    pub(super) fn decoration(&mut self) -> ObjectId {
        let manager = self.bind(Kind::zxdg_decoration_manager_v1);
        let id = self.new_id();
        self.send(manager, &zxdg_decoration_manager_v1::Request::get_toplevel_decoration { id, toplevel: self.toplevel });
        id.0
    }

    /// Reads until everything sent so far is answered, or the connection has ended.
    pub(super) fn settle(&mut self) {
        let callback = self.new_id();
        self.send(DISPLAY, &wl_display::Request::sync { callback });
        let mut bytes = [0; 4096];
        loop {
            let mut fds = Vec::with_capacity(64);
            match self.w.net().unix_stream_recv_fds(&self.socket, &mut bytes, &mut fds) {
                Ok(Some(0)) | Err(_) => {
                    self.over = true;
                    return;
                }
                Ok(Some(many)) => self.came.extend_from_slice(&bytes[..many]),
                Ok(None) => {
                    let _ = self.w.net().poll_by(&self.socket, Interest::READABLE, Timestamp::MAX);
                }
            }
            while let Ok(Some(header)) = Header::read(&self.came)
                && header.len <= self.came.len()
            {
                let message: Vec<_> = self.came.drain(..header.len).collect();
                self.event(&header, &message[HEADER..]);
                if header.object == callback.0 {
                    return;
                }
            }
        }
    }

    fn event(&mut self, header: &Header, body: &[u8]) {
        let (on, op) = (header.object, header.opcode);
        if on == DISPLAY {
            if let Ok(wl_display::Event::error { code, .. }) = Wire::read(op, body) {
                self.error = Some(code);
            }
        } else if on.get() == 2 {
            if let Ok(wl_registry::Event::global { name, interface, version }) = Wire::read(op, body) {
                self.globals.push((interface.to_string(), name, version));
            }
        } else if on == self.xdg {
            if let Ok(xdg_surface::Event::configure { serial }) = Wire::read(op, body) {
                self.configured = Some(serial);
            }
        } else if on == self.params
            && let Ok(zwp_linux_buffer_params_v1::Event::created { buffer }) = Wire::read(op, body)
        {
            self.buffer = Some(buffer.0);
        }
    }
}
