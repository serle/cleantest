//! All connections of a machine that reach another, and whose segment is whose.

use core::mem;
use std::{collections::BTreeMap, net::SocketAddrV4, vec::Vec};

use worldports::Timestamp;

use super::{
    conn::{Conn, Options, Program, Stage},
    error::CallError,
    half::{Door, Half, Line},
    segment::{Pair, Segment, What},
};

/// The longest accept queue a program may ask for (`somaxconn`).
const LONGEST_QUEUE: usize = 4096;

/// A connection, named for as long as its program holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ConnId(u64);

/// A listening socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ListenerId(u64);

/// What happened that a waiting thread may want to look at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Told {
    /// The dialled connection is up.
    Up(ConnId),
    /// The connection is in the listener's accept queue.
    Admitted(ListenerId, ConnId),
    /// Bytes, or the end, moved through the connection's pair.
    Moved(ConnId),
    /// The connection is over; an error may be pending.
    Over(ConnId),
}

struct Listener<D> {
    at: SocketAddrV4,
    backlog: usize,
    options: Options,
    door: D,
    /// The connections of `Far` that wait to be accepted, and the others that share the queue.
    waiting: usize,
    others: usize,
}

impl<D> Listener<D> {
    /// A queue holds one more than its backlog.
    const fn is_full(&self) -> bool {
        self.waiting + self.others > self.backlog
    }
}

/// A machine's connections to others.
pub(crate) struct Far<D: Door> {
    conns: BTreeMap<ConnId, Conn<D::Half>>,
    /// The living ones, by their four numbers. One that is over has no place here, so its address
    /// is free while its program still reads.
    names: BTreeMap<Pair, ConnId>,
    listeners: BTreeMap<ListenerId, Listener<D>>,
    made: u64,
    told: Vec<Told>,
}

impl<D: Door> Default for Far<D> {
    fn default() -> Self {
        Self {
            conns: BTreeMap::new(),
            names: BTreeMap::new(),
            listeners: BTreeMap::new(),
            made: 0,
            told: Vec::new(),
        }
    }
}

impl<D: Door> Far<D> {
    const fn made(&mut self) -> u64 {
        self.made += 1;
        self.made
    }

    pub(super) fn conn(&self, id: ConnId) -> Option<&Conn<D::Half>> {
        self.conns.get(&id)
    }

    pub(super) fn conn_mut(&mut self, id: ConnId) -> Option<&mut Conn<D::Half>> {
        self.conns.get_mut(&id)
    }

    pub(super) fn conns(&self) -> impl Iterator<Item = &Conn<D::Half>> {
        self.conns.values()
    }

    /// The four numbers of a connection.
    pub(crate) fn pair(&self, id: ConnId) -> Option<Pair> {
        Some(self.conn(id)?.pair)
    }

    /// What happened since this was last asked.
    pub(crate) fn told(&mut self) -> Vec<Told> {
        mem::take(&mut self.told)
    }

    /// When [`tick`](Self::tick) is next wanted.
    pub(crate) fn deadline(&self) -> Option<Timestamp> {
        self.conns.values().filter_map(Conn::due).min()
    }

    /// Does what is due at `now`.
    pub(crate) fn tick(&mut self, now: Timestamp, line: &mut impl Line) {
        let mut due: Vec<_> = self.conns.iter().filter_map(|(id, c)| Some((c.due().filter(|due| *due <= now)?, *id))).collect();
        due.sort_unstable();
        for (_, id) in due {
            self.look(id, now, line);
        }
    }

    /// Does all there is to do for `id`: called after everything its program did with the pair.
    pub(crate) fn look(&mut self, id: ConnId, now: Timestamp, line: &mut impl Line) {
        let Some(conn) = self.conns.get_mut(&id) else { return };
        if conn.look(now, line) {
            self.told.push(Told::Moved(id));
        }
        self.tidy(id);
    }

    /// Takes a connection that is over from the names, and from everywhere once nobody holds it.
    fn tidy(&mut self, id: ConnId) {
        let Some(conn) = self.conns.get_mut(&id) else { return };
        if conn.stage != Stage::Over {
            return;
        }
        let pair = conn.pair;
        let unseen = matches!(conn.program, Program::Awaited(_)) && conn.half.is_none();
        if conn.gone() || unseen {
            self.conns.remove(&id);
        } else if !mem::replace(&mut conn.announced, true) {
            self.told.push(Told::Over(id));
        }
        if self.names.get(&pair) == Some(&id) {
            self.names.remove(&pair);
        }
    }

    /// Who has these four numbers now.
    fn named(&mut self, pair: Pair, now: Timestamp) -> Option<ConnId> {
        let id = *self.names.get(&pair)?;
        if !self.conns.get(&id).is_some_and(|c| c.expired(now)) {
            return Some(id);
        }
        self.forget(id);
        None
    }

    /// Ends the stay of a connection that only answers for the peer's sake.
    fn forget(&mut self, id: ConnId) {
        if let Some(conn) = self.conns.get_mut(&id) {
            conn.stage = Stage::Over;
            self.tidy(id);
        }
    }

    /// The addresses that connections hold whose program is gone, each with its `SO_REUSEADDR`.
    pub(crate) fn held(&mut self, now: Timestamp) -> impl Iterator<Item = (SocketAddrV4, bool)> + '_ {
        let past: Vec<_> = self.conns.iter().filter(|(_, c)| c.expired(now)).map(|(id, _)| *id).collect();
        for id in past {
            self.forget(id);
        }
        self.conns.values().filter(|c| c.gone()).map(|c| (c.pair.own, c.options.reuse))
    }

    /// Dials: `half` is the network's end of the pair under the program's socket.
    ///
    /// # Errors
    ///
    /// `AddressTaken` while another connection has the same four numbers.
    pub(crate) fn dial(&mut self, pair: Pair, half: D::Half, options: Options, now: Timestamp, line: &mut impl Line) -> Result<ConnId, CallError> {
        if self.named(pair, now).is_some() {
            return Err(CallError::AddressTaken);
        }
        let id = ConnId(self.made());
        let mut conn = Conn::new(pair, line.number(), Stage::Dialling, Program::Holds, options, now);
        conn.half = Some(half);
        conn.greet(None, now, line);
        self.conns.insert(id, conn);
        self.names.insert(pair, id);
        Ok(id)
    }

    /// Takes connections to `at`, whose address may be the unspecified one.
    pub(crate) fn listen(&mut self, at: SocketAddrV4, backlog: usize, options: Options, door: D) -> ListenerId {
        let id = ListenerId(self.made());
        let listener = Listener {
            at,
            backlog: backlog.min(LONGEST_QUEUE),
            options,
            door,
            waiting: 0,
            others: 0,
        };
        self.listeners.insert(id, listener);
        id
    }

    /// How many connections from elsewhere wait in the listener's queue beside those known here.
    pub(crate) fn others(&mut self, id: ListenerId, waiting: usize) {
        if let Some(listener) = self.listeners.get_mut(&id) {
            listener.others = waiting;
        }
    }

    /// The program accepted `id`.
    pub(crate) fn accepted(&mut self, id: ConnId) {
        if let Some(conn) = self.conns.get_mut(&id)
            && let Program::Awaited(listener) = mem::replace(&mut conn.program, Program::Holds)
            && let Some(listener) = self.listeners.get_mut(&listener)
        {
            listener.waiting -= 1;
        }
    }

    /// The listener's last descriptor is closed: whoever waits to be accepted is told, and whoever
    /// is not yet connected is forgotten.
    pub(crate) fn close_listener(&mut self, id: ListenerId, line: &mut impl Line) {
        self.listeners.remove(&id);
        let waiting: Vec<_> = self.conns.iter().filter(|(_, c)| c.program == Program::Awaited(id)).map(|(id, _)| *id).collect();
        for id in waiting {
            let Some(mut conn) = self.conns.remove(&id) else { continue };
            if conn.stage == Stage::Over {
                continue;
            }
            self.names.remove(&conn.pair);
            if conn.stage != Stage::HalfOpen {
                conn.reset(line);
            }
        }
    }

    /// The last descriptor of `id` is closed.
    pub(crate) fn close(&mut self, id: ConnId, now: Timestamp, line: &mut impl Line) {
        let Some(conn) = self.conns.get_mut(&id) else { return };
        let unread = !conn.inward.is_empty() || conn.inward.dropped || conn.half.as_mut().is_some_and(Half::broken);
        conn.orphan();
        match conn.stage {
            Stage::Dialling => conn.stage = Stage::Over,
            Stage::Up if unread => conn.reset(line),
            _ => return self.look(id, now, line),
        }
        self.tidy(id);
    }

    /// The options of a connection's socket are now `options`.
    pub(crate) fn set(&mut self, id: ConnId, options: Options, now: Timestamp) {
        if let Some(conn) = self.conns.get_mut(&id) {
            conn.set_options(options, now);
        }
    }

    /// The options of a listening socket are now `options`: later connections have them.
    pub(crate) fn set_listener(&mut self, id: ListenerId, options: Options) {
        if let Some(listener) = self.listeners.get_mut(&id) {
            listener.options = options;
        }
    }

    /// A segment arrives.
    pub(crate) fn take(&mut self, segment: &Segment, now: Timestamp, line: &mut impl Line) {
        if !line.is_own(*segment.to.ip()) {
            return;
        }
        let pair = segment.pair();
        let Some(id) = self.named(pair, now) else { return self.take_strange(segment, now, line) };
        let Some(conn) = self.conns.get_mut(&id) else { return };
        if let What::Syn { stamp, .. } = segment.what {
            match conn.stage {
                _ if segment.sender == conn.theirs => conn.greet(Some(stamp), now, line),
                Stage::Lingering => {
                    self.forget(id);
                    self.take_strange(segment, now, line);
                }
                Stage::Dialling => {}
                _ => conn.acknowledge(None, line),
            }
            return;
        }
        // The number comes before the stage: an end that dials must still tell a peer that its
        // connection of an older life is dead.
        if segment.receiver != conn.mine {
            if segment.what != What::Reset {
                line.send(segment.refusal());
                if conn.stage == Stage::Dialling {
                    conn.hurry(now);
                }
            }
            return;
        }
        if conn.stage == Stage::HalfOpen && matches!(segment.what, What::Ack { .. } | What::Data { .. }) && !self.admit(id) {
            return;
        }
        self.hear(id, segment, now, line);
        self.look(id, now, line);
    }

    /// `segment` is for the connection `id`.
    fn hear(&mut self, id: ConnId, segment: &Segment, now: Timestamp, line: &mut impl Line) {
        let Some(conn) = self.conns.get_mut(&id) else { return };
        match &segment.what {
            What::SynAck { room, stamp, echo } => {
                if conn.stage == Stage::HalfOpen {
                    return;
                }
                conn.heard(now, *echo);
                if conn.stage == Stage::Dialling {
                    conn.meet(segment.sender, *room);
                    conn.up();
                    self.told.push(Told::Up(id));
                }
                conn.answer(*stamp);
            }
            What::Data { at, bytes, end, stamp } if conn.stage != Stage::Dialling => {
                conn.heard(now, None);
                conn.answer(*stamp);
                conn.arrived(*at, bytes, *end, now, line);
            }
            What::Ack { upto, room, echo } if conn.stage != Stage::Dialling => {
                conn.heard(now, *echo);
                conn.acknowledged(*upto, *room);
            }
            What::Reset => conn.refused(),
            _ => {}
        }
    }

    /// The peer named this end's number, so the connection is up, if the queue has room for it.
    fn admit(&mut self, id: ConnId) -> bool {
        let Some(conn) = self.conns.get_mut(&id) else { return false };
        let Program::Awaited(to) = conn.program else { return false };
        let Some(listener) = self.listeners.get_mut(&to).filter(|l| !l.is_full()) else { return false };
        let Some(half) = listener.door.admit() else { return false };
        listener.waiting += 1;
        conn.half = Some(half);
        conn.up();
        self.told.push(Told::Admitted(to, id));
        true
    }

    /// A segment of no connection known here.
    fn take_strange(&mut self, segment: &Segment, now: Timestamp, line: &mut impl Line) {
        let pair = segment.pair();
        let What::Syn { room, stamp } = segment.what else {
            if segment.what != What::Reset {
                line.send(segment.refusal());
            }
            return;
        };
        let here = |l: &Listener<D>| l.at.port() == pair.own.port() && (l.at.ip() == pair.own.ip() || l.at.ip().is_unspecified());
        let found = self.listeners.iter().filter(|(_, l)| here(l)).min_by_key(|(_, l)| l.at.ip().is_unspecified());
        let Some((listener, l)) = found else {
            line.send(segment.refusal());
            return;
        };
        if l.is_full() {
            return;
        }
        let mut conn = Conn::new(pair, line.number(), Stage::HalfOpen, Program::Awaited(*listener), l.options, now);
        conn.meet(segment.sender, room);
        conn.greet(Some(stamp), now, line);
        let id = ConnId(self.made());
        self.conns.insert(id, conn);
        self.names.insert(pair, id);
    }
}
