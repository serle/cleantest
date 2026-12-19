//! The OS catalogue's rows, one file per family of calls.

mod datagrams;
mod descriptors;
mod devices;
mod files;
mod locks;
mod memory;
mod process;
mod processes;
mod ring;
mod shm;
mod signals;
mod sockets;
mod wait;

pub(crate) use self::{
    datagrams::DATAGRAMS, descriptors::DESCRIPTORS, devices::DEVICES, files::FILES, locks::LOCKS, memory::MEMORY, process::PROCESS, processes::PROCESSES, ring::RING, shm::SHM, signals::SIGNALS,
    sockets::SOCKETS, wait::WAIT,
};
