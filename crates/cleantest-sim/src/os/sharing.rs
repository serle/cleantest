//! `SimOs`'s calls for sharing between devices and processes, as items of its `Os`
//! implementation: each is `Host`'s own typed call over [`SimKernel`](super::SimKernel), which
//! answers the dma-buf, sync-file, syncobj and udmabuf requests from its modelled objects, and
//! the identity and pin calls from the host model. A syncobj wait with a deadline is the world
//! clock's, as every wait of `SimOs` is.

/// Expands to `SimOs`'s sharing calls.
macro_rules! sharing_calls {
    () => {
        #[track_caller]
        fn udmabuf_create(&self, memfd: &impl AsDescriptor<Self>, range: Range<usize>) -> io::Result<DmaBuf<Self::Fd>> {
            let _call = announce("os.udmabuf_create", || format!("{} {range:?}", descriptor(memfd)));
            self.inner.udmabuf_create(&inner_descriptor(memfd), range)
        }
        #[track_caller]
        fn udmabuf_create_list(&self, ranges: &[(&Self::Fd, Range<usize>)]) -> io::Result<DmaBuf<Self::Fd>> {
            let _call = announce("os.udmabuf_create_list", || format!("{} ranges", ranges.len()));
            self.inner.udmabuf_create_list(ranges)
        }
        #[track_caller]
        fn udmabuf_limits(&self) -> io::Result<UdmabufLimits> {
            let _call = announce("os.udmabuf_limits", String::new);
            self.inner.udmabuf_limits()
        }
        #[track_caller]
        fn dma_buf_sync_start<K>(&self, buf: &DmaBuf<Self::Fd, K>, access: SyncAccess) -> io::Result<()> {
            let _call = announce("os.dma_buf_sync_start", || format!("{access:?}"));
            self.inner.dma_buf_sync_start(buf, access)
        }
        #[track_caller]
        fn dma_buf_sync_end<K>(&self, buf: &DmaBuf<Self::Fd, K>, access: SyncAccess) -> io::Result<()> {
            let _call = announce("os.dma_buf_sync_end", || format!("{access:?}"));
            self.inner.dma_buf_sync_end(buf, access)
        }
        #[track_caller]
        fn dma_buf_export_sync_file<K>(&self, buf: &DmaBuf<Self::Fd, K>, access: SyncAccess) -> io::Result<SyncFile<Self::Fd>> {
            let _call = announce("os.dma_buf_export_sync_file", || format!("{access:?}"));
            self.inner.dma_buf_export_sync_file(buf, access)
        }
        #[track_caller]
        fn dma_buf_import_sync_file<K>(&self, buf: &DmaBuf<Self::Fd, K>, file: &SyncFile<Self::Fd>, access: SyncAccess) -> io::Result<()> {
            let _call = announce("os.dma_buf_import_sync_file", || format!("{access:?}"));
            self.inner.dma_buf_import_sync_file(buf, file, access)
        }
        #[track_caller]
        fn dma_buf_info<K>(&self, buf: &DmaBuf<Self::Fd, K>) -> io::Result<DmaBufInfo> {
            let _call = announce("os.dma_buf_info", String::new);
            self.inner.dma_buf_info(buf)
        }
        #[track_caller]
        fn descriptor_kind(&self, fd: &impl AsDescriptor<Self>) -> io::Result<DescriptorKind> {
            let _call = announce("os.descriptor_kind", || descriptor(fd));
            self.inner.descriptor_kind(&inner_descriptor(fd))
        }
        #[track_caller]
        fn sync_file_merge(&self, a: &SyncFile<Self::Fd>, b: &SyncFile<Self::Fd>, name: &CStr) -> io::Result<SyncFile<Self::Fd>> {
            let _call = announce("os.sync_file_merge", || name.to_string_lossy().into_owned());
            self.inner.sync_file_merge(a, b, name)
        }
        #[track_caller]
        fn sync_file_info(&self, file: &SyncFile<Self::Fd>) -> io::Result<SyncFileInfo> {
            let _call = announce("os.sync_file_info", String::new);
            self.inner.sync_file_info(file)
        }
        #[track_caller]
        fn syncobj_create(&self, node: &Path, signalled: bool) -> io::Result<Syncobj<Self::Fd>> {
            let _call = announce("os.syncobj_create", || format!("{} signalled {signalled}", node.display()));
            self.inner.syncobj_create(node, signalled)
        }
        #[track_caller]
        fn syncobj_import(&self, node: &Path, fd: &impl AsDescriptor<Self>) -> io::Result<Syncobj<Self::Fd>> {
            let _call = announce("os.syncobj_import", || format!("{}", node.display()));
            self.inner.syncobj_import(node, &inner_descriptor(fd))
        }
        #[track_caller]
        fn syncobj_export(&self, obj: &Syncobj<Self::Fd>) -> io::Result<OpaqueFd<Self::Fd>> {
            let _call = announce("os.syncobj_export", || format!("handle {}", obj.handle()));
            self.inner.syncobj_export(obj)
        }
        #[track_caller]
        fn syncobj_signal(&self, obj: &Syncobj<Self::Fd>, point: u64) -> io::Result<()> {
            let _call = announce("os.syncobj_signal", || format!("handle {} at {point}", obj.handle()));
            self.inner.syncobj_signal(obj, point)
        }
        #[track_caller]
        fn syncobj_query(&self, obj: &Syncobj<Self::Fd>) -> io::Result<u64> {
            let _call = announce("os.syncobj_query", || format!("handle {}", obj.handle()));
            self.inner.syncobj_query(obj)
        }
        #[track_caller]
        fn syncobj_wait(&self, obj: &Syncobj<Self::Fd>, point: u64) -> io::Result<bool> {
            let _call = announce("os.syncobj_wait", || format!("handle {} at {point}", obj.handle()));
            let signalled = run::answered(self.inner.syncobj_wait(obj, point).map(|signalled| signalled.then_some(())))?;
            Ok(signalled.is_some())
        }
        #[track_caller]
        fn syncobj_wait_by(&self, obj: &Syncobj<Self::Fd>, point: u64, deadline: Timestamp) -> io::Result<Option<()>> {
            let _world = WorldCall::enter();
            let (file, handle) = (obj.file().as_fd(), obj.handle());
            let looked = self.spin("syncobj_wait_by", &[], deadline, || match self.kernel().syncobj_wait_modelled(file, handle, point) {
                Ok(()) => Some(Ok(())),
                Err(e) if e.raw_os_error() == Some(libc::ETIME) => None,
                Err(e) => Some(Err(e)),
            });
            looked.transpose()
        }
        #[track_caller]
        fn syncobj_eventfd(&self, obj: &Syncobj<Self::Fd>, point: u64, eventfd: &impl AsDescriptor<Self>) -> io::Result<()> {
            let _call = announce("os.syncobj_eventfd", || format!("handle {} at {point}", obj.handle()));
            self.inner.syncobj_eventfd(obj, point, &inner_descriptor(eventfd))
        }
        #[track_caller]
        fn syncobj_transfer(&self, dst: &Syncobj<Self::Fd>, dst_point: u64, src: &Syncobj<Self::Fd>, src_point: u64) -> io::Result<()> {
            let _call = announce("os.syncobj_transfer", || format!("handle {} at {dst_point} from {} at {src_point}", dst.handle(), src.handle()));
            self.inner.syncobj_transfer(dst, dst_point, src, src_point)
        }
        #[track_caller]
        fn syncobj_export_sync_file(&self, obj: &Syncobj<Self::Fd>, point: u64) -> io::Result<SyncFile<Self::Fd>> {
            let _call = announce("os.syncobj_export_sync_file", || format!("handle {} at {point}", obj.handle()));
            self.inner.syncobj_export_sync_file(obj, point)
        }
        #[track_caller]
        fn syncobj_import_sync_file(&self, obj: &Syncobj<Self::Fd>, file: &SyncFile<Self::Fd>, point: u64) -> io::Result<()> {
            let _call = announce("os.syncobj_import_sync_file", || format!("handle {} at {point}", obj.handle()));
            self.inner.syncobj_import_sync_file(obj, file, point)
        }
        #[track_caller]
        fn dup_cloexec_from(&self, fd: &impl AsDescriptor<Self>, floor: RawFd) -> io::Result<OwnedFd> {
            let _call = announce("os.dup_cloexec_from", || format!("from {floor}"));
            self.inner.dup_cloexec_from(&inner_descriptor(fd), floor)
        }
        #[track_caller]
        fn kcmp_file_number(&self, held: &impl AsDescriptor<Self>, number: RawFd) -> io::Result<Ordering> {
            let _call = announce("os.kcmp_file_number", || format!("{number}"));
            self.inner.kcmp_file_number(&inner_descriptor(held), number)
        }
        #[track_caller]
        unsafe fn adopt_fd_number(&self, number: RawFd) -> Result<Self::Fd, HandBackError<OwnedFd>> {
            let _call = announce("os.adopt_fd_number", || format!("{number}"));
            // A process inside a seeded run was handed copies of its own, whose numbers in this
            // process are others. One stays in its table until the call is through: killed at the
            // call's scheduling point, the process still has it to give back.
            let here = self.process.inherited_at(number);
            // SAFETY: the number of a descriptor the table gives up below, or the caller upholds
            // `Os::adopt_fd_number`'s `# Safety`, which is the inner call's.
            let adopted = unsafe { self.inner.adopt_fd_number(here.unwrap_or(number)) };
            if let Some(handed) = self.process.take_inherited(number) {
                self.kernel().objects().arrived(handed.as_fd());
                let _ = handed.into_raw_fd();
            }
            adopted.inspect(|fd| self.kernel().taken_over(fd.as_fd()))
        }
        #[track_caller]
        fn peer_pidfd(&self, socket: &impl AsDescriptor<Self>) -> io::Result<Self::Pidfd> {
            let _call = announce("os.peer_pidfd", || descriptor(socket));
            self.inner.peer_pidfd(&inner_descriptor(socket))
        }
        #[track_caller]
        fn process_identity(&self, pidfd: &Self::Pidfd) -> io::Result<ProcessIdentity> {
            let _call = announce("os.process_identity", String::new);
            self.inner.process_identity(pidfd)
        }
        #[track_caller]
        fn self_identity(&self) -> io::Result<ProcessIdentity> {
            let _call = announce("os.self_identity", String::new);
            self.inner.self_identity()
        }
        #[track_caller]
        fn memory_pins(&self) -> io::Result<Pins> {
            let _call = announce("os.memory_pins", String::new);
            self.inner.memory_pins()
        }
    };
}

pub(super) use sharing_calls;
