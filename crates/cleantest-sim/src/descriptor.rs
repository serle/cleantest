//! The test world's descriptors: every part names a resource by its real descriptor
//! ([`HostDescriptor`]), so a test world's file, mapping descriptor or socket crosses to any of
//! its parts, as the same std or kernel resource does in the production world.

use std::{
    fs::File,
    io::{PipeReader, PipeWriter},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::{UnixDatagram, UnixListener, UnixStream},
    },
};

use worldports::{AsDescriptor, AsPidfd, AsSocket, Descriptors, LibraryFd, RingIssuer, Scheduled, Threads};
use worldports_host::{
    HostDescriptor, LibcChild, LibcFd, LibcPhc, LibcPidfd, LibcPipeReader, LibcPipeWriter, LibcPoller, LibcRandom, LibcReceivedFd, LibcReceivedSocket, LibcRing, LibcTcpListener, LibcTcpStream,
    LibcUdpSocket, LibcUnixSeqpacket, LibcUnixSeqpacketListener, LibcUnixStream, LibcUnixStreamListener, PosixRegion,
};

use super::{
    SimClock,
    env::SimEnv,
    fs::{SimDir, SimFile, SimFs},
    loader::SimLoader,
    network::{SimXdpRx, SimXdpTx},
    os::{Inner, SimKernel, SimOs},
    processes::{InnerProcesses, SimProcesses},
    shm::SimShm,
    signals::{InnerSignals, SimSignals, SimSubscription},
    sockets::SimNet,
    threads::SimThreads,
};

/// Each part names its descriptors as the host does: a resource of the world's own as itself,
/// and a resource the host's typed parts made as the host names it to its own `Os`, so what a
/// check of the descriptor learnt stays with it.
macro_rules! sim_descriptors {
    ($($part:ty),+ ; $own:tt ; $host:tt) => {
        $(
            impl Descriptors for $part {
                type Descriptor<'a> = HostDescriptor<'a>;
                #[inline]
                fn library_descriptor<'a>(fd: &'a LibraryFd<'_>) -> HostDescriptor<'a> {
                    HostDescriptor::new(fd.as_fd())
                }
            }
            sim_descriptors!(@own $part; $own);
            sim_descriptors!(@host $part; $host);
        )+
    };
    (@own $part:ty; [$($res:ty),+ $(,)?]) => {
        $(
            impl AsDescriptor<$part> for $res {
                #[inline]
                fn as_descriptor(&self) -> HostDescriptor<'_> {
                    HostDescriptor::new(self.as_fd())
                }
            }
        )+
    };
    (@host $part:ty; [$($res:ident),+ $(,)?]) => {
        $(
            impl AsDescriptor<$part> for $res<SimKernel> {
                #[inline]
                fn as_descriptor(&self) -> HostDescriptor<'_> {
                    <Self as AsDescriptor<Inner>>::as_descriptor(self)
                }
            }
        )+
    };
}

sim_descriptors!(SimOs, SimFs, SimShm, SimNet, SimSignals, SimProcesses;
    [SimFile, SimDir, SimXdpRx, SimXdpTx, File, OwnedFd, BorrowedFd<'_>, UnixStream, UnixListener, UnixDatagram, PipeReader, PipeWriter];
    [
        LibcFd, LibcPidfd, LibcPoller, PosixRegion, LibcTcpStream, LibcTcpListener, LibcUdpSocket, LibcUnixStream, LibcUnixStreamListener, LibcUnixSeqpacket,
        LibcUnixSeqpacketListener, LibcReceivedFd, LibcReceivedSocket, LibcPhc, LibcChild, LibcPipeReader,
        LibcPipeWriter,
    ]
);

/// A ring names itself to every part as the host's typed calls name it, whichever thread may
/// issue on it.
macro_rules! sim_rings {
    ($($part:ty),+ $(,)?) => {
        $(
            impl<I: RingIssuer> AsDescriptor<$part> for LibcRing<SimKernel, I> {
                #[inline]
                fn as_descriptor(&self) -> HostDescriptor<'_> {
                    <Self as AsDescriptor<Inner>>::as_descriptor(self)
                }
            }
        )+
    };
}

sim_rings!(SimOs, SimFs, SimShm, SimNet, SimSignals, SimProcesses);

/// A subscription names its event counter, and nothing in a process that did not subscribe.
macro_rules! sim_subscriptions {
    ($($part:ty),+ $(,)?) => {
        $(
            impl AsDescriptor<$part> for SimSubscription {
                #[inline]
                fn as_descriptor(&self) -> HostDescriptor<'_> {
                    self.host_descriptor()
                }
            }
        )+
    };
}

sim_subscriptions!(SimOs, SimFs, SimShm, SimNet, SimSignals, SimProcesses);

/// A pidfd as the host's signals part takes it: whatever the program's value, its descriptor.
pub(crate) struct InnerPidfd<'a>(HostDescriptor<'a>);

/// `target` for the host's typed `pidfd_send_signal`.
pub(crate) fn inner_pidfd<'a>(target: &'a (impl AsPidfd<SimSignals> + ?Sized)) -> InnerPidfd<'a> {
    InnerPidfd(target.as_descriptor())
}

impl AsDescriptor<InnerSignals> for InnerPidfd<'_> {
    #[inline]
    fn as_descriptor(&self) -> HostDescriptor<'_> {
        self.0
    }
}
impl AsPidfd<InnerSignals> for InnerPidfd<'_> {}

/// A descriptor handed to a child, as the host's processes part takes it.
pub(crate) struct InnerDescriptorOf<'a>(HostDescriptor<'a>);

impl<'a> InnerDescriptorOf<'a> {
    pub(crate) fn of(fd: &'a (dyn AsDescriptor<SimProcesses> + Sync)) -> Self {
        Self(fd.as_descriptor())
    }
}

impl AsDescriptor<InnerProcesses> for InnerDescriptorOf<'_> {
    #[inline]
    fn as_descriptor(&self) -> HostDescriptor<'_> {
        self.0
    }
}

/// The sockets `SimNet`'s calls take.
macro_rules! sim_sockets {
    ($($res:ident),+ $(,)?) => {
        $(impl AsSocket<SimNet> for $res<SimKernel> {})+
    };
}

sim_sockets!(
    LibcTcpStream,
    LibcTcpListener,
    LibcUdpSocket,
    LibcUnixStream,
    LibcUnixStreamListener,
    LibcUnixSeqpacket,
    LibcUnixSeqpacketListener,
    LibcReceivedSocket
);

impl AsSocket<SimNet> for SimXdpRx {}
impl AsSocket<SimNet> for SimXdpTx {}

impl AsPidfd<SimSignals> for LibcPidfd<SimKernel> {}
impl AsPidfd<SimSignals> for LibcChild<SimKernel> {}

/// The world's own parts wait on the world's clock and on real threads alike, so each sits
/// beside any `Threads`.
macro_rules! scheduled {
    ($($part:ty),+ $(,)?) => {
        $(impl<T: Threads> Scheduled<T> for $part {})+
    };
}

scheduled!(SimClock, SimFs, SimEnv, SimOs, SimShm, SimLoader, SimNet, SimSignals, SimProcesses, SimThreads);

/// The host's random part, handed out whole: it never waits.
impl Scheduled<SimThreads> for LibcRandom<SimKernel> {}
impl<T: Threads> Scheduled<T> for crate::RealClock {}
