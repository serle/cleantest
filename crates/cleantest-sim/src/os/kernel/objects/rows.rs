//! `Kernel`'s rows `SimKernel` answers from the modelled objects, as items of its `Kernel`
//! implementation: the opens and looks that name them, and every request on them.

/// Expands to `SimKernel`'s `Kernel` rows for the modelled objects.
macro_rules! objects_rows {
    () => {
        #[track_caller]
        fn openat(&self, dir: Option<BorrowedFd<'_>>, path: &Path, flags: c_int, mode: u32) -> io::Result<OwnedFd> {
            self.open_modelled(dir, path, flags, mode)
        }
        #[track_caller]
        fn readlinkat(&self, dir: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<PathBuf> {
            self.link_modelled(dir, path)
        }
        #[track_caller]
        fn statx(&self, fd: BorrowedFd<'_>, mask: StatxMask) -> io::Result<Statx> {
            self.statx_modelled(fd, mask)
        }
        #[track_caller]
        fn dup_cloexec_from(&self, fd: BorrowedFd<'_>, floor: RawFd) -> io::Result<OwnedFd> {
            self.dup_from_modelled(fd, floor)
        }
        #[track_caller]
        fn kcmp_file_number(&self, a: BorrowedFd<'_>, b: RawFd) -> io::Result<Ordering> {
            self.kcmp_number_modelled(a, b)
        }
        #[track_caller]
        unsafe fn udmabuf_create(&self, dev: BorrowedFd<'_>, memfd: BorrowedFd<'_>, offset: u64, size: u64) -> io::Result<OwnedFd> {
            self.udmabuf_modelled(dev, &[(memfd, offset, size)])
        }
        #[track_caller]
        unsafe fn udmabuf_create_list(&self, dev: BorrowedFd<'_>, items: &[(BorrowedFd<'_>, u64, u64)]) -> io::Result<OwnedFd> {
            self.udmabuf_modelled(dev, items)
        }
        #[track_caller]
        unsafe fn dma_buf_sync(&self, buf: BorrowedFd<'_>, access: u32, end: bool) -> io::Result<()> {
            self.dma_buf_sync_modelled(buf, access, end)
        }
        #[track_caller]
        unsafe fn dma_buf_export_sync_file(&self, buf: BorrowedFd<'_>, access: u32) -> io::Result<OwnedFd> {
            self.dma_buf_export_modelled(buf, access)
        }
        #[track_caller]
        unsafe fn dma_buf_import_sync_file(&self, buf: BorrowedFd<'_>, file: BorrowedFd<'_>, access: u32) -> io::Result<()> {
            self.dma_buf_import_modelled(buf, file, access)
        }
        #[track_caller]
        unsafe fn sync_file_merge(&self, a: BorrowedFd<'_>, b: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
            self.sync_file_merge_modelled(a, b, name)
        }
        #[track_caller]
        unsafe fn sync_file_info(&self, file: BorrowedFd<'_>) -> io::Result<(String, i32, u32)> {
            self.sync_file_info_modelled(file)
        }
        #[track_caller]
        unsafe fn syncobj_create(&self, dev: BorrowedFd<'_>, signalled: bool) -> io::Result<u32> {
            self.syncobj_create_modelled(dev, signalled)
        }
        #[track_caller]
        unsafe fn syncobj_destroy(&self, dev: BorrowedFd<'_>, handle: u32) -> io::Result<()> {
            self.syncobj_destroy_modelled(dev, handle)
        }
        #[track_caller]
        unsafe fn syncobj_handle_to_fd(&self, dev: BorrowedFd<'_>, handle: u32, sync_file: bool, point: u64) -> io::Result<OwnedFd> {
            self.syncobj_to_fd_modelled(dev, handle, sync_file, point)
        }
        #[track_caller]
        unsafe fn syncobj_fd_to_handle(&self, dev: BorrowedFd<'_>, fd: BorrowedFd<'_>, into: Option<u32>, point: u64) -> io::Result<u32> {
            self.syncobj_from_fd_modelled(dev, fd, into, point)
        }
        #[track_caller]
        unsafe fn syncobj_timeline_signal(&self, dev: BorrowedFd<'_>, handle: u32, point: u64) -> io::Result<()> {
            self.syncobj_signal_modelled(dev, handle, point)
        }
        #[track_caller]
        unsafe fn syncobj_query(&self, dev: BorrowedFd<'_>, handle: u32) -> io::Result<u64> {
            self.syncobj_query_modelled(dev, handle)
        }
        #[track_caller]
        unsafe fn syncobj_timeline_wait(&self, dev: BorrowedFd<'_>, handle: u32, point: u64, _until_nsec: i64) -> io::Result<()> {
            self.syncobj_wait_modelled(dev, handle, point)
        }
        #[track_caller]
        unsafe fn syncobj_eventfd(&self, dev: BorrowedFd<'_>, handle: u32, point: u64, eventfd: BorrowedFd<'_>) -> io::Result<()> {
            self.syncobj_eventfd_modelled(dev, handle, point, eventfd)
        }
        #[track_caller]
        unsafe fn syncobj_transfer(&self, dev: BorrowedFd<'_>, dst: u32, dst_point: u64, src: u32, src_point: u64) -> io::Result<()> {
            self.syncobj_transfer_modelled(dev, dst, dst_point, src, src_point)
        }
    };
}

pub(in crate::os::kernel) use objects_rows;
