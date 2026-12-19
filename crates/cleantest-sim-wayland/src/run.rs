//! The running compositor: a thread of the world that listens, reads, refreshes and writes
//! ([`SimCompositor`]).

use core::{num::NonZeroUsize, time::Duration};
use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

use cleantest_sim::SimWorld;
use worldports::{AsDescriptor, EventfdFlags, Interest, PollEntry, RandomStream, Timestamp, prelude::*};

use crate::{
    keys::KeyName,
    kit::{Came, Goes, Kit},
    peer::{Peer, Shared},
    scene::{Act, Die, KeyPress, Scene, Step},
    seen::Seen,
};

type Socket = <<SimWorld as World>::Net as Net>::UnixStream;
type Listener = <<SimWorld as World>::Net as Net>::UnixStreamListener;
type Joins = <<SimWorld as World>::Threads as Threads>::JoinHandle<()>;

/// The most bytes a program may leave unread, as `libwayland` has it by default.
const UNREAD: usize = 1 << 20;
/// The descriptors taken at once: more than `libwayland` sends with one message.
const DESCRIPTORS: usize = 64;

/// What the test says to the running compositor.
#[derive(Debug)]
enum Order {
    Act(Act),
    Stop,
}

/// A compositor in a world: programs of the world reach it at `$WAYLAND_DISPLAY`.
///
/// It is a thread of the world, so the world's scheduler, clock and seed decide all it does. The
/// test plays the user by the scene's script, or by [`act`](Self::act).
///
/// Its drop stops it, and panics with what it found, unless the thread is panicking already;
/// [`stop`](Self::stop) returns the same to look at.
#[derive(Debug)]
#[must_use = "its drop stops the compositor"]
pub struct SimCompositor {
    w: SimWorld,
    seen: Arc<Mutex<Seen>>,
    orders: Arc<Mutex<VecDeque<Order>>>,
    bell: Arc<Goes>,
    thread: Option<Joins>,
}

impl SimCompositor {
    /// Starts a compositor that plays `scene`, listening before this returns.
    ///
    /// The world declares `XDG_RUNTIME_DIR` and `WAYLAND_DISPLAY` in its `env:`, and a GPU with a
    /// `render_node:`.
    ///
    /// # Panics
    ///
    /// In a world without these, or whose kernel has no more descriptors or threads.
    #[track_caller]
    pub fn start(w: &SimWorld, scene: Scene) -> Self {
        let address = address(w);
        let seen = Arc::default();
        let orders = Arc::default();
        let bell = w.os().eventfd(0, EventfdFlags::empty()).expect("an eventfd");
        let bell = Arc::new(bell);
        let mut seed = [0; 32];
        seed[..8].copy_from_slice(&scene.compositor.seed.to_ne_bytes());
        let mut script = scene.script.clone();
        script.sort_by_key(|step| step.at);
        let shared = Shared::new(Kit::new(w), scene, Arc::clone(&seen), RandomStream::from_seed(seed));
        let mut running = Running {
            started: w.clock().now_unobserved(),
            listener: None,
            address,
            bell: Arc::clone(&bell),
            orders: Arc::clone(&orders),
            shared,
            script: script.into(),
            ups: Vec::new(),
            clients: Vec::new(),
            tick: None,
            deaf_until: None,
            back_at: None,
            w: w.clone(),
        };
        running.listen();
        let thread = w.threads().spawn("compositor", move || running.run()).expect("a thread");
        Self {
            w: w.clone(),
            seen,
            orders,
            bell,
            thread: Some(thread),
        }
    }

    /// Does one thing of the script now: as soon as the compositor's thread runs.
    pub fn act(&self, act: Act) {
        self.order(Order::Act(act));
    }

    fn order(&self, order: Order) {
        lock(&self.orders).push_back(order);
        // Nothing to do for a refusal: a world that ends its threads refuses every call.
        let _ = self.w.os().eventfd_write(&*self.bell, 1);
    }

    /// What it saw so far.
    #[must_use]
    pub fn seen(&self) -> Seen {
        lock(&self.seen).clone()
    }

    /// Stops it, closing every connection, and returns what it saw.
    ///
    /// # Panics
    ///
    /// Where its own thread panicked.
    pub fn stop(mut self) -> Seen {
        let ended = self.end();
        let seen = core::mem::take(&mut *lock(&self.seen));
        if let Err(panic) = ended {
            std::panic::resume_unwind(panic);
        }
        seen
    }

    fn end(&mut self) -> thread::Result<()> {
        let Some(mut thread) = self.thread.take() else { return Ok(()) };
        self.order(Order::Stop);
        match self.w.threads().join_by(&mut thread, Timestamp::MAX) {
            Ok(Some(ended)) => ended,
            Ok(None) | Err(_) => Ok(()),
        }
    }
}

impl Drop for SimCompositor {
    fn drop(&mut self) {
        let ended = self.end();
        if thread::panicking() {
            return;
        }
        if let Err(panic) = ended {
            std::panic::resume_unwind(panic);
        }
        lock(&self.seen).assert_clean();
    }
}

fn lock<T>(on: &Mutex<T>) -> MutexGuard<'_, T> {
    on.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a program of this world looks for its compositor.
fn address(w: &SimWorld) -> PathBuf {
    let display = w.env().var_os("WAYLAND_DISPLAY").map_or_else(|| "wayland-0".into(), PathBuf::from);
    if display.is_absolute() {
        return display;
    }
    let dir = w.env().var_os("XDG_RUNTIME_DIR").expect("the world's `env:` declares XDG_RUNTIME_DIR");
    w.fs().create_dir_all(&dir).expect("the runtime directory");
    PathBuf::from(dir).join(display)
}

/// One program's connection.
struct Client {
    socket: Socket,
    peer: Peer,
    gone: bool,
}

/// The compositor's thread.
struct Running {
    w: SimWorld,
    started: Timestamp,
    listener: Option<Listener>,
    address: PathBuf,
    bell: Arc<Goes>,
    orders: Arc<Mutex<VecDeque<Order>>>,
    shared: Shared,
    script: VecDeque<Step>,
    /// The keys to let go of, and when.
    ups: Vec<(Timestamp, KeyName)>,
    clients: Vec<Client>,
    /// The next refresh with something to do.
    tick: Option<Timestamp>,
    deaf_until: Option<Timestamp>,
    back_at: Option<Timestamp>,
}

impl Running {
    fn listen(&mut self) {
        // One that exited leaves its socket behind.
        let _ = self.w.fs().remove_file(&self.address);
        let listener = self.w.net().unix_stream_listen(&self.address, 16, &[]);
        self.listener = Some(listener.unwrap_or_else(|e| panic!("a compositor at {}: {e}", self.address.display())));
    }

    fn run(mut self) {
        loop {
            let now = self.w.clock().now_unobserved();
            // What the last refresh was to show came before it, so it is shown before more is read.
            if let Some(tick) = self.tick.take_if(|tick| *tick <= now) {
                for client in &mut self.clients {
                    client.peer.refresh(&mut self.shared, tick);
                }
            }
            self.accept();
            self.read(now);
            if !self.obey(now) {
                break;
            }
            for client in &mut self.clients {
                client.peer.look(&self.shared, now);
                client.peer.check_pings(&self.shared, now);
            }
            if let Some(how) = self.shared.dies.take() {
                self.exit(how, now);
            }
            self.write(now);
            self.sleep();
        }
        let now = self.w.clock().now_unobserved();
        for client in &mut self.clients {
            client.peer.check_all(&self.shared);
            client.peer.drop_all(&self.shared, true, now);
        }
        let _ = self.w.fs().remove_file(&self.address);
    }

    fn accept(&mut self) {
        while let Some(listener) = &self.listener
            && let Ok(Some((socket, _))) = self.w.net().unix_stream_accept(listener)
        {
            self.shared.seen().connections += 1;
            self.clients.push(Client {
                socket,
                peer: Peer::new(self.shared.has),
                gone: false,
            });
        }
    }

    fn read(&mut self, now: Timestamp) {
        self.deaf_until.take_if(|until| *until <= now);
        if self.deaf_until.is_some() {
            return;
        }
        let mut bytes = [0; 4096];
        for client in self.clients.iter_mut().filter(|c| !c.gone) {
            while !client.peer.over {
                let mut fds: Vec<Came> = Vec::with_capacity(DESCRIPTORS);
                match self.w.net().unix_stream_recv_fds(&client.socket, &mut bytes, &mut fds) {
                    Ok(Some(0)) => client.gone = true,
                    Ok(Some(many)) => {
                        client.peer.read(&mut self.shared, &bytes[..many], fds.into_iter(), now);
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => client.gone = true,
                }
                break;
            }
        }
    }

    /// Does what the test and the script say is due; `false` once it is to stop.
    fn obey(&mut self, now: Timestamp) -> bool {
        loop {
            // Taken one at a time: an order's work calls the world, and the lock is not held then.
            let next = lock(&self.orders).pop_front();
            match next {
                Some(Order::Act(act)) => self.act(&act, now),
                Some(Order::Stop) => return false,
                None => break,
            }
        }
        for (_, key) in self.ups.extract_if(.., |(at, _)| *at <= now) {
            for client in &mut self.clients {
                client.peer.key(key, false);
            }
        }
        while let Some(step) = self.script.pop_front_if(|step| self.started + step.at <= now) {
            self.act(&step.act, now);
        }
        true
    }

    fn act(&mut self, act: &Act, now: Timestamp) {
        match act {
            Act::StopReading(how_long) => self.deaf_until = Some(now + *how_long),
            Act::Die(how) => self.exit(*how, now),
            Act::SeatHas(has) => self.shared.has = *has,
            Act::Withdraw(what) => self.shared.withdrawn.push(what.clone()),
            Act::Key(KeyPress { press, held }) => self.ups.push((now + *held, *press)),
            _ => {}
        }
        // A window is one program's; the rest is every program's.
        let of_one = matches!(
            act,
            Act::Focus(_) | Act::Unfocus(_) | Act::Point(_) | Act::Click(_) | Act::Press(_) | Act::Resize(_) | Act::Hide(_) | Act::Show(_) | Act::CloseAsked(_) | Act::Error(_)
        );
        let mut done = matches!(act, Act::StopReading(_) | Act::Die(_));
        for client in self.clients.iter_mut().filter(|c| !c.gone && !c.peer.over) {
            if !(of_one && done) {
                done |= client.peer.act(&mut self.shared, act, now);
            }
        }
        if !done {
            let at = now.saturating_since(self.started);
            self.shared.find(format!("the script's {act:?}, {at:?} after the start, had no window or program to happen to"));
        }
    }

    /// Exits as a process does: every connection closes with what was not sent.
    fn exit(&mut self, how: Die, now: Timestamp) {
        for mut client in self.clients.drain(..) {
            client.peer.drop_all(&self.shared, how.releases, now);
        }
        self.listener = None;
        self.tick = None;
        self.back_at = how.back_after.map(|after| now + after);
    }

    fn write(&mut self, now: Timestamp) {
        for client in &mut self.clients {
            let sent = client.send(&self.w, &mut self.shared);
            client.gone |= sent.is_err() || client.peer.out.len() > UNREAD || client.peer.over && client.peer.out.is_empty();
        }
        for mut client in self.clients.extract_if(.., |c| c.gone) {
            client.peer.drop_all(&self.shared, true, now);
        }
    }

    /// Sleeps until something came or something is due.
    fn sleep(&mut self) {
        let now = self.w.clock().now_unobserved();
        if self.back_at.take_if(|at| *at <= now).is_some() {
            self.listen();
        }
        let os = self.w.os();
        for point in self.shared.arm.drain(..) {
            os.syncobj_eventfd(&point.on, point.at, &*self.bell).expect("a timeline that was imported");
        }
        let refresh: Duration = self.shared.scene.compositor.refresh.0;
        let ticks = self.clients.iter().filter_map(|c| c.peer.next_refresh(now, refresh));
        self.tick = ticks.chain(self.tick).min();
        let due = [self.tick, self.deaf_until, self.back_at, self.script.front().map(|s| self.started + s.at)];
        let ups = self.ups.iter().map(|(at, _)| *at);
        let pings = self.clients.iter().filter_map(|c| c.peer.deadline());
        let until = due.into_iter().flatten().chain(ups).chain(pings).min().unwrap_or(Timestamp::MAX);

        let listens = if self.deaf_until.is_some() { Interest::empty() } else { Interest::READABLE };
        let mut entries = vec![PollEntry::new(&*self.bell, Interest::READABLE)];
        entries.extend(self.listener.iter().map(|l| PollEntry::new(l, Interest::READABLE)));
        entries.extend(self.clients.iter().map(|c| {
            let writes = if c.peer.out.is_empty() { Interest::empty() } else { Interest::WRITABLE };
            PollEntry::new(&c.socket, listens | writes)
        }));
        match os.poll_by(&mut entries, until) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => panic!("the compositor's poll: {error}"),
        }
        let _: Option<_> = os.eventfd_read(&*self.bell).expect("the bell");
    }
}

impl Client {
    /// Sends what is to be sent, each descriptor with the first byte of its message.
    fn send(&mut self, w: &SimWorld, shared: &mut Shared) -> io::Result<()> {
        let Peer { out, out_fds, .. } = &mut self.peer;
        while !out.is_empty() {
            let here = out_fds.iter().take_while(|(at, _)| *at == 0).count();
            let mut end = out_fds.get(here).map_or(out.len(), |(at, _)| *at);
            let split = shared.scene.faults.split;
            if let Some(span) = split {
                end = end.min(shared.draw(span).max(1) as usize);
            }
            let fds: Vec<_> = out_fds.iter().take(here).map(|(_, fd)| fd as &(dyn AsDescriptor<_> + Sync)).collect();
            let sent = w.net().unix_stream_send_fds(&self.socket, &fds, &out[..end])?;
            let Some(sent) = sent.and_then(NonZeroUsize::new).map(NonZeroUsize::get) else { break };
            out.drain(..sent);
            out_fds.drain(..here);
            for (at, _) in out_fds.iter_mut() {
                *at -= sent;
            }
            if split.is_some() {
                break;
            }
        }
        Ok(())
    }
}
