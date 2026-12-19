//! `SimOs`'s ring calls, as items of its `Os` implementation: each is the simulated ring's own
//! (`RingCore`), journaled under the ring's number.

/// Expands to `SimOs`'s ring calls.
macro_rules! ring_calls {
    () => {
        #[track_caller]
        fn ring_setup(&self, cfg: worldports::RingConfig) -> io::Result<Self::Ring<worldports::AnyThread>> {
            let _world = WorldCall::enter();
            self.enter("ring_setup", || format!("{} entries", cfg.entries))?;
            ring::RingCore::new(self, &cfg, ring::Made::Shared).map(ring::SimRing::new)
        }
        #[track_caller]
        fn ring_setup_single_issuer(&self, cfg: worldports::RingConfig) -> io::Result<Self::Ring<worldports::SingleIssuer>> {
            let _world = WorldCall::enter();
            self.enter("ring_setup_single_issuer", || format!("{} entries", cfg.entries))?;
            ring::RingCore::new(self, &cfg, ring::Made::Single).map(ring::SimRing::new)
        }
        #[track_caller]
        fn ring_setup_polled(&self, cfg: worldports::RingConfig) -> io::Result<Self::Ring<worldports::Polled>> {
            let _world = WorldCall::enter();
            self.enter("ring_setup_polled", || format!("{} entries", cfg.entries))?;
            ring::RingCore::new(self, &cfg, ring::Made::Polled).map(ring::SimRing::new)
        }
        fn ring_register<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, fd: &(impl AsDescriptor<Self> + ?Sized)) -> io::Result<worldports::FixedFile<I>> {
            let _world = WorldCall::enter();
            let fd = fd.as_descriptor().fd()?;
            let nvme = self.nvme_device(fd);
            if ring.core.made == ring::Made::Polled {
                ring.core.live()?;
                if !nvme.map_or_else(|| self.kernel().fs().polls(fd), |d| d.polled) {
                    return Err(worldports::PolledRefusal::NoPollQueues.into());
                }
            }
            ring.core.register(fd, nvme)
        }
        fn nvme_identify(&self, fd: &impl AsDescriptor<Self>, cns: worldports::Cns) -> io::Result<worldports::IdentifyPage> {
            let _world = WorldCall::enter();
            let d = self.nvme_of(fd.as_descriptor().fd()?, "nvme_identify")?;
            let host = self.process.machine.host.lock();
            let spec = host.machine.spec().block.iter().find(|b| b.nvme_numbers() == Some((d.controller, d.namespace)));
            let (model, firmware) = spec.map_or(("", ""), |b| (b.model.as_deref().unwrap_or("cleantest NVMe"), b.firmware.as_deref().unwrap_or("1.0")));
            d.identify(cns, &ring::namespaces_of(&host.machine, d.controller), model, firmware)
        }
        fn nvme_namespace(&self, fd: &impl AsDescriptor<Self>) -> io::Result<worldports::NvmeNamespace> {
            let _world = WorldCall::enter();
            self.nvme_of(fd.as_descriptor().fd()?, "nvme_namespace").map(ring::NvmeDevice::to_namespace)
        }
        fn ring_recv_group<I: RingIssuer>(&self, ring: &Self::Ring<I>) -> io::Result<worldports::Group> {
            ring.core.live()?;
            Ok(ring.core.identity.group(0))
        }
        fn ring_new_recv_group<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, slots: u32) -> io::Result<worldports::Group> {
            let _world = WorldCall::enter();
            ring.core.new_group(slots)
        }
        fn ring_take_slot<I: RingIssuer>(&self, ring: &mut Self::Ring<I>) -> io::Result<Option<worldports::Slot<I>>> {
            ring.core.live()?;
            Ok(ring.core.books.lend().map(|(i, generation)| ring.core.identity.slot(i, generation)))
        }
        fn ring_fill<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, slot: &mut worldports::Slot<I>, bytes: &[u8]) -> io::Result<usize> {
            ring.core.fill(slot, 0, bytes, false)
        }
        fn ring_fill_at<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, slot: &mut worldports::Slot<I>, at: usize, bytes: &[u8]) -> io::Result<usize> {
            ring.core.fill(slot, at, bytes, true)
        }
        fn ring_set_len<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, slot: &mut worldports::Slot<I>, len: usize) -> io::Result<()> {
            ring.core.set_len(slot, len)
        }
        fn ring_stats<I: RingIssuer>(&self, ring: &Self::Ring<I>) -> io::Result<worldports::RingStats> {
            ring.core.live()?;
            Ok(ring.core.stats())
        }
        fn ring_buffer_released<I: RingIssuer>(&self, ring: &Self::Ring<I>, release: worldports::BufferRelease) -> io::Result<bool> {
            let released = ring.core.buffer_released(release)?;
            Ok(run::look("os.ring_buffer_released", || released.then_some(())).is_some())
        }
        fn ring_released_buffers<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, out: &mut Vec<worldports::BufferRelease>) -> io::Result<usize> {
            run::look("os.ring_released_buffers", || ring.core.released_buffers(out).map(|n| (n > 0).then_some(n)).transpose()).unwrap_or(Ok(0))
        }
        fn ring_submit<I: RingIssuer>(&self, ring: &mut Self::Ring<I>) -> io::Result<u32> {
            let _world = WorldCall::enter();
            ring.core.live()?;
            ring.core.submit()
        }
        #[track_caller]
        fn ring_enter_by<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, wait_for: u32, deadline: Timestamp) -> io::Result<Option<u32>> {
            let _world = WorldCall::enter();
            self.ring_wait(&mut ring.core, wait_for, deadline)
        }
        #[expect(unsafe_code, reason = "a contract: the caller upholds `Os::ring_register_buffer`'s `# Safety`")]
        unsafe fn ring_register_buffer<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, addr: core::ptr::NonNull<u8>, len: usize) -> io::Result<worldports::BufferIndex> {
            let _world = WorldCall::enter();
            // SAFETY: the caller's contract, passed on.
            unsafe { ring.core.register_buffer(addr, len) }
        }
        #[track_caller]
        fn ring_push<'f, I: RingIssuer>(&self, ring: &mut Self::Ring<I>, op: worldports::RingOp<'f, I>) -> Result<(), worldports::HandBackError<worldports::RingOp<'f, I>>> {
            let _world = WorldCall::enter();
            ring.core.push(op)
        }
        #[track_caller]
        fn ring_push_chain<'f, I: RingIssuer, const N: usize>(
            &self,
            ring: &mut Self::Ring<I>,
            ops: [worldports::RingOp<'f, I>; N],
        ) -> Result<(), worldports::HandBackError<[worldports::RingOp<'f, I>; N]>> {
            let _world = WorldCall::enter();
            ring.core.push_chain(ops)
        }
        fn ring_next<'r, I: RingIssuer>(&self, ring: &'r mut Self::Ring<I>) -> io::Result<Option<Self::Completion<'r, I>>> {
            let _world = WorldCall::enter();
            ring.core.live()?;
            // Nothing due is nothing yet: a thread that polls its ring lets time reach the next
            // completion, whose instant is an event of the run's.
            let done = run::look("os.ring_next", || ring.core.reap());
            Ok(done.map(|done| ring::SimCompletion::new(&mut ring.core, done)))
        }
        #[track_caller]
        #[expect(unsafe_code, reason = "a contract: no card fills the area, so nothing is asked of it")]
        unsafe fn ring_zcrx_register(
            &self,
            ring: &mut Self::Ring<worldports::SingleIssuer>,
            cfg: &worldports::ZcrxConfig,
            area: core::ptr::NonNull<u8>,
            len: usize,
        ) -> io::Result<worldports::ZcrxQueue> {
            let _world = WorldCall::enter();
            self.enter("ring_zcrx_register", || format!("interface {} queue {}", cfg.ifindex, cfg.rxq))?;
            ring.core.zcrx_register(cfg, Ok((area.as_ptr().expose_provenance(), len)))
        }
        #[track_caller]
        #[expect(unsafe_code, reason = "a contract: the registration arms a card to write the dma-buf")]
        unsafe fn ring_zcrx_register_dma_buf<F: AsDescriptor<Self>, K>(
            &self,
            ring: &mut Self::Ring<worldports::SingleIssuer>,
            cfg: &worldports::ZcrxConfig,
            buf: &worldports::DmaBuf<F, K>,
        ) -> io::Result<worldports::ZcrxQueue> {
            let _world = WorldCall::enter();
            let area = self.kernel().dma_buf_at(AsDescriptor::<Self>::as_descriptor(buf).fd()?);
            self.enter("ring_zcrx_register_dma_buf", || format!("interface {} queue {}", cfg.ifindex, cfg.rxq))?;
            ring.core.zcrx_register(cfg, Err(area))
        }
        fn ring_zcrx_bytes<'r>(&self, ring: &'r Self::Ring<worldports::SingleIssuer>, buf: &'r worldports::ZcrxBuf) -> io::Result<&'r [u8]> {
            ring.core.zcrx_bytes(buf)
        }
        fn ring_zcrx_refill(&self, ring: &mut Self::Ring<worldports::SingleIssuer>, buf: worldports::ZcrxBuf) -> Result<(), worldports::HandBackError<worldports::ZcrxBuf>> {
            ring.core.zcrx_refill(buf)
        }
        fn ring_slot_bytes_mut<'r, I: RingIssuer>(&self, ring: &'r mut Self::Ring<I>, slot: &worldports::Slot<I>) -> io::Result<&'r mut [u8]> {
            ring.core.bytes_mut(slot)
        }
        fn ring_unregister<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, file: worldports::FixedFile<I>) -> Result<(), worldports::HandBackError<worldports::FixedFile<I>>> {
            let _world = WorldCall::enter();
            ring.core.unregister(file)
        }
        fn ring_unregister_buffer<I: RingIssuer>(
            &self,
            ring: &mut Self::Ring<I>,
            buffer: worldports::BufferIndex,
        ) -> Result<worldports::BufferRelease, worldports::HandBackError<worldports::BufferIndex>> {
            let _world = WorldCall::enter();
            ring.core.unregister_buffer(buffer)
        }
        fn ring_give_back<I: RingIssuer>(&self, ring: &mut Self::Ring<I>, slot: worldports::Slot<I>) -> Result<(), worldports::HandBackError<worldports::Slot<I>>> {
            ring.core.give_back(slot)
        }
        fn ring_close<I: RingIssuer>(&self, mut ring: Self::Ring<I>) -> Result<(), worldports::HandBackError<Self::Ring<I>>> {
            let _world = WorldCall::enter();
            match ring.core.close() {
                // Closed again and again until its last operation has ended: a poll as any.
                Err(error) if error.kind() == io::ErrorKind::ResourceBusy => {
                    run::nothing_yet("os.ring_close");
                    Err(worldports::HandBackError { error, value: ring })
                }
                Ok(()) => Ok(()),
                Err(error) => Err(worldports::HandBackError { error, value: ring }),
            }
        }
        #[track_caller]
        fn ring_close_by<I: RingIssuer>(&self, mut ring: Self::Ring<I>, deadline: Timestamp) -> Result<(), worldports::HandBackError<Self::Ring<I>>> {
            let _world = WorldCall::enter();
            match self.ring_close_wait(&mut ring.core, deadline) {
                Ok(()) => Ok(()),
                Err(error) => Err(worldports::HandBackError { error, value: ring }),
            }
        }
    };
}

pub(crate) use ring_calls;
