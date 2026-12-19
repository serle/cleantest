//! Devmem TCP's bindings, the kernel's side: a dma-buf bound to a card's receive queues, or for
//! sends, until the last copy of the netlink socket that made it is closed.

use std::{collections::BTreeSet, io, sync::Arc, vec::Vec};

use super::{State, errno, ports};
use crate::os::DmaBufObject;

/// One binding.
pub(super) struct Binding {
    pub(super) port: usize,
    /// The receive queues it fills; none for a send binding.
    pub(super) queues: Vec<u32>,
    pub(super) area: Area,
    /// The pages of a receive binding the card may fill.
    pub(super) free: BTreeSet<u64>,
}

/// The memory a binding's card reads or fills.
pub(super) enum Area {
    DmaBuf(Arc<DmaBufObject>),
    /// A ring's zero-copy receive area, the program's own pages, at this address.
    Memory(usize),
}

impl State {
    /// `NETDEV_CMD_BIND_RX`: the binding's id.
    pub(crate) fn devmem_bind_rx(&mut self, ifindex: u32, queues: &[u32], buf: Option<Arc<DmaBufObject>>) -> io::Result<u32> {
        let port = self.port(ifindex)?;
        let buf = self.bindable(port, buf)?;
        if queues.is_empty() {
            return Err(errno(libc::EINVAL));
        }
        let p = &self.ports[port];
        for queue in queues {
            p.queues.get(*queue as usize).ok_or_else(|| errno(libc::ERANGE))?.unbound(&p.program)?;
        }
        let id = self.number();
        for queue in queues {
            self.ports[port].queues[*queue as usize].dmabuf = Some(id);
        }
        self.bindings.insert(
            id,
            Binding {
                port,
                queues: queues.to_vec(),
                free: (0..buf.size / 4096).collect(),
                area: Area::DmaBuf(buf),
            },
        );
        Ok(id)
    }

    /// Whether the card of `ifindex` splits headers from payload, so it can fill a program's
    /// memory from `queue`: `false` for the loopback, `ENODEV` for an index no port has,
    /// `ERANGE` for a queue past the card's.
    pub(crate) fn splits_headers(&self, ifindex: u32, queue: u32) -> io::Result<bool> {
        let port = self.port(ifindex)?;
        if port == ports::LOOPBACK {
            return Ok(false);
        }
        let p = &self.ports[port];
        if p.queues.get(queue as usize).is_none() {
            return Err(errno(libc::ERANGE));
        }
        Ok(p.spec.devmem)
    }

    /// `NETDEV_CMD_BIND_TX`: the binding's id.
    pub(crate) fn devmem_bind_tx(&mut self, ifindex: u32, buf: Option<Arc<DmaBufObject>>) -> io::Result<u32> {
        let port = self.port(ifindex)?;
        let buf = self.bindable(port, buf)?;
        let id = self.number();
        self.bindings.insert(
            id,
            Binding {
                port,
                queues: Vec::new(),
                area: Area::DmaBuf(buf),
                free: BTreeSet::new(),
            },
        );
        Ok(id)
    }

    /// What a bind needs of the card, then of the descriptor: `EOPNOTSUPP` for a card without
    /// devmem, `EINVAL` for a descriptor that is no dma-buf.
    fn bindable(&self, port: usize, buf: Option<Arc<DmaBufObject>>) -> io::Result<Arc<DmaBufObject>> {
        if !self.ports[port].spec.devmem {
            return Err(errno(libc::EOPNOTSUPP));
        }
        buf.ok_or_else(|| errno(libc::EINVAL))
    }

    /// The last copy of binding `id`'s netlink socket is closed: its queues are free.
    pub(crate) fn devmem_unbound(&mut self, id: u32) {
        let Some(b) = self.bindings.remove(&id) else { return };
        for queue in b.queues {
            let q = &mut self.ports[b.port].queues[queue as usize];
            (q.dmabuf, q.ring) = (None, false);
        }
    }
}
