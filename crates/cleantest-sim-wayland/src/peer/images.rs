//! Images: what formats are taken, and the dma-bufs a client hands over.

use std::sync::Arc;

use devlib_wayland::{
    Fourcc, Modifier,
    wire::{self, Kind, NewId, ObjectId, zwp_linux_buffer_params_v1, zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_v1},
};

use super::{Done, Object, Peer, Shared};
use crate::kit::{FORMATS, Import, Kit, MODIFIERS, PlaneSent, table};

/// The planes of an image that is still to be made.
#[derive(Debug, Default)]
pub(super) struct Params {
    planes: [Option<PlaneSent>; 4],
    used: bool,
}

impl Peer {
    pub(super) fn images(&mut self, shared: &mut Shared, on: u32, kind: Kind, op: u16, body: &[u8]) -> Done {
        if kind == Kind::zwp_linux_dmabuf_v1 {
            match self.parse(op, body)? {
                zwp_linux_dmabuf_v1::Request::create_params { params_id } => {
                    let id = self.make(params_id, Kind::zwp_linux_buffer_params_v1, 0)?;
                    self.params.insert(id, Params::default());
                }
                zwp_linux_dmabuf_v1::Request::get_default_feedback { id } => {
                    let id = self.make(id, Kind::zwp_linux_dmabuf_feedback_v1, 0)?;
                    self.formats(&shared.kit, id);
                }
                zwp_linux_dmabuf_v1::Request::destroy {} => {}
            }
            return Ok(());
        }
        match self.parse(op, body)? {
            zwp_linux_buffer_params_v1::Request::add {
                plane_idx,
                offset,
                stride,
                modifier_hi,
                modifier_lo,
                ..
            } => {
                let modifier = Modifier(u64::from(modifier_hi) << 32 | u64::from(modifier_lo));
                self.add(&shared.kit, on, plane_idx, (offset, stride, modifier))
            }
            zwp_linux_buffer_params_v1::Request::create { width, height, format, .. } => self.create(shared, on, [width, height], Fourcc(format)),
            zwp_linux_buffer_params_v1::Request::destroy {} => {
                self.params.remove(&on);
                Ok(())
            }
        }
    }

    fn add(&mut self, kit: &Kit, on: u32, at: u32, (offset, stride, modifier): (u32, u32, Modifier)) -> Done {
        use zwp_linux_buffer_params_v1::error;
        let fd = self.came.pop_front();
        let params = self.params.entry(on).or_default();
        let slot = usize::try_from(at).ok().and_then(|at| params.planes.get_mut(at));
        let wrong = match slot {
            _ if params.used => (error::ALREADY_USED, "a plane after the image was made".into()),
            None => (error::PLANE_IDX, format!("plane {at} of 4")),
            Some(Some(_)) => (error::PLANE_SET, format!("plane {at} twice")),
            Some(slot) => {
                *slot = fd.map(|fd| PlaneSent {
                    buf: kit.memory(&fd),
                    offset,
                    stride,
                    modifier,
                });
                return Ok(());
            }
        };
        Err(self.wrong(on, wrong.0, wrong.1))
    }

    fn create(&mut self, shared: &mut Shared, on: u32, size: [i32; 2], format: Fourcc) -> Done {
        use zwp_linux_buffer_params_v1::{Event, error};
        let params = self.params.entry(on).or_default();
        if params.used {
            return Err(self.wrong(on, error::ALREADY_USED, "two images of one set of planes"));
        }
        params.used = true;
        let planes = params.planes.each_mut().map(Option::take);
        let many = planes.iter().flatten().count();
        let same = planes.iter().flatten().map(|p| p.modifier).all(|m| Some(m) == planes[0].as_ref().map(|p| p.modifier));
        let [Some(first), rest @ ..] = planes else {
            return Err(self.wrong(on, error::INCOMPLETE, "an image with no first plane"));
        };
        // Each format here has one plane, and what comes after it is the layout's own.
        if rest.iter().skip(many - 1).any(Option::is_some) {
            return Err(self.wrong(on, error::INCOMPLETE, "an image with a plane missing"));
        }
        if size[0] <= 0 || size[1] <= 0 {
            return Err(self.wrong(on, error::INVALID_DIMENSIONS, format!("an image of {size:?}")));
        }
        if !same {
            return Err(self.wrong(on, error::INVALID_FORMAT, "planes of different modifiers"));
        }
        shared.images += 1;
        let number = shared.images;
        let taken = FORMATS.contains(&format) && MODIFIERS.contains(&first.modifier) && !shared.faults().import_failed.contains(&number);
        let import = if taken { shared.kit.import(number, size, first) } else { Import::Failed };
        match import {
            Import::OutOfBounds => return Err(self.wrong(on, error::OUT_OF_BOUNDS, "a plane reaches past its memory")),
            Import::Failed => self.tell(on, &Event::failed {}),
            Import::Taken(picture) => {
                let buffer = self.next_buffer;
                self.next_buffer += 1;
                self.objects.insert(buffer, Object { kind: Kind::wl_buffer, of: 0 });
                self.pictures.insert(buffer, Arc::new(picture));
                if let Some(id) = ObjectId::new(buffer) {
                    self.tell(on, &Event::created { buffer: NewId(id) });
                }
            }
        }
        Ok(())
    }

    /// Says the formats: the table, then what the monitor reads directly, then what the GPU takes.
    fn formats(&mut self, kit: &Kit, on: u32) {
        use zwp_linux_dmabuf_feedback_v1::{Event, tranche_flags};
        let table = table();
        let size = u32::try_from(table.len()).unwrap_or(0);
        self.out_fds.push_back((self.out.len(), kit.file(c"formats", &table)));
        self.tell(on, &Event::format_table { fd: wire::Fd, size });
        let device = || kit.device.to_ne_bytes().into();
        self.tell(on, &Event::main_device { device: device() });
        let indices = |of: &[u16]| of.iter().flat_map(|i| i.to_ne_bytes()).collect();
        let all: Vec<u16> = (0..).take(FORMATS.len() * MODIFIERS.len()).collect();
        for (flags, rows) in [(tranche_flags::SCANOUT, &[8, 0][..]), (tranche_flags::SAMPLING, &all)] {
            self.tell(on, &Event::tranche_target_device { device: device() });
            self.tell(on, &Event::tranche_flags { flags });
            self.tell(on, &Event::tranche_formats { indices: indices(rows) });
            self.tell(on, &Event::tranche_done {});
        }
        self.tell(on, &Event::done {});
    }
}
