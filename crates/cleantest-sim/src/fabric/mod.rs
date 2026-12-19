//! The fabric: the links of one machine's ports and cards, or of several machines', and everything
//! that is on its way on one.
//!
//! ```text
//!  a card's engine or a port's kernel          the fabric                       the far end
//!  ───────────────────────────────    ─────────────────────────────    ────────────────────────
//!  send(end, parcel)             ──▶  unit ≤ MTU?   end plugged in?
//!                                     queue full? ─▶ lost
//!                                     leaves when the line is free
//!                                     draws: lost? twice? late?
//!                                               │
//!                                     at its time: cut since? ─▶ lost
//!                                               └──────────────▶  the engines that speak its
//!                                                                 protocol, in declared order;
//!                                                                 then the port's kernel
//! ```
//!
//! A [`LinkEnd`] is where a link meets the machine: a port of a card, or a card that has no named
//! port. Several engines and the kernel may share one. A message an end sends to its own address
//! never reaches the link: the card turns it round.
//!
//! Each machine holds a door to the fabric (`MachineLinks`), and is told of what arrives by it: the
//! fabric numbers the ends of all machines, and keeps the run's time.
//!
//! The fabric's lock is taken last: nothing is called under it, so a sender may hold its own. A
//! parcel is handed to its receiver with no lock held.

mod carrier;
mod door;
mod draws;
mod handle;
mod link;
mod parcel;
mod power;
mod report;

use core::{
    fmt, mem,
    net::Ipv4Addr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString as _},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    vec::Vec,
};

use worldports::Timestamp;

pub(crate) use self::door::MachineLinks;
pub(crate) use self::link::{FrameFaults, LinkRules, LinkSpec, USUAL_MTU};
use self::{door::Owner, draws::Draws, link::Line};
pub use self::{
    handle::{NoSuchEnd, NoSuchWay, SimLinks, Traffic},
    parcel::{Body, ETHERNET_FRAMES, LinkAddress, NotAFrame, Parcel, Route, Size},
};
use crate::{
    network::Segment,
    network::slip_past,
    os::ring::Span,
    points::WHOLE,
    sched::{
        core::Events,
        place::{Fired, MachineId},
        run::firing,
    },
};

/// What a frame takes at the least once a second program on a port sends it back: two such ports
/// never pass one between them in no time.
pub(crate) const TURN_ROUND: Duration = Duration::from_micros(1);
/// The flows whose last arrival is kept before those that are over are forgotten.
const FLOWS: usize = 1024;

/// Where a link meets a machine: one of its ports, or one of its cards, by the machine's own count.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LinkEnd(pub(crate) usize);

/// What a declared end is.
#[derive(Clone, Debug)]
pub(crate) struct EndSpec {
    /// The port's name, or the card's; after its machine's, where there are several.
    pub(crate) name: String,
    /// Its machine's place among the fabric's.
    pub(crate) machine: usize,
    /// The interface it is, by its place in the network's table.
    pub(crate) port: Option<usize>,
    /// The cards on it, by their places, with what each speaks.
    pub(crate) cards: Vec<(usize, &'static [&'static str])>,
    /// The time to the other end, where the link declares none.
    pub(crate) latency: Span,
}

impl EndSpec {
    /// The protocols some owner of the end takes.
    pub(crate) fn speaks(&self) -> BTreeSet<&'static str> {
        let cards = self.cards.iter().flat_map(|(_, speaks)| speaks.iter().copied());
        cards.chain(self.port.map(|_| ETHERNET_FRAMES)).collect()
    }
}

struct End {
    spec: EndSpec,
    link: Option<usize>,
    /// Its cable is in.
    plugged: bool,
    /// Its machine has no power: it sends nothing and takes nothing.
    dark: bool,
    /// Nor does it give the light the far end of a cable has its carrier by.
    unlit: bool,
    /// How often it was pulled out: what was on the way then is lost.
    pulled: u64,
    /// The addresses its owners say they have.
    claims: BTreeSet<LinkAddress>,
    /// The groups the switch sends it, each from an instant; and whether it was ever asked to.
    joined: BTreeMap<LinkAddress, Timestamp>,
    out: Line,
    /// From the switch to it.
    into: Line,
    traffic: Traffic,
}

struct Link {
    spec: LinkSpec,
    /// Which end was last heard from under an address.
    learned: BTreeMap<LinkAddress, usize>,
    /// What an end sends another is lost, and how often that began.
    cuts: BTreeMap<(usize, usize), Cut>,
    carried: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cut {
    /// Since when of the run it is cut; `None` while it is not.
    since: Option<u64>,
    times: u64,
}

/// A parcel on its way.
struct Transit {
    from: usize,
    to: usize,
    parcel: Parcel,
    /// When the last of it left its sender.
    left: Timestamp,
    /// The cuts and pulls there had been between the two when it left; `None` for one that turns
    /// round inside its card, which no cable carries.
    breaks: Option<u64>,
    /// How many later ones of its flow have overtaken it.
    overtaken: u8,
}

type Flow = (usize, usize, u64);

struct State {
    ends: Vec<End>,
    links: Vec<Link>,
    due: BTreeMap<(Timestamp, u64), Transit>,
    /// When the last parcel of each flow arrives.
    last: BTreeMap<Flow, Timestamp>,
    sent: u64,
    /// Some thread is handing parcels over.
    running: bool,
    draws: Draws,
    /// Undeclared times are drawn: the fabric is in a scheduled run.
    scheduled: bool,
    /// Lines for the journals, each of the machine it is of, written at the next hand-over or at
    /// the end.
    remarks: Vec<(usize, String)>,
}

/// The links, and what travels on them.
pub(crate) struct Fabric {
    /// There is a link, or a card that speaks on one.
    wired: bool,
    /// The threads run free, so whoever sends hands over what is due.
    free: AtomicBool,
    state: Mutex<State>,
    /// One for each machine.
    owners: Vec<OnceLock<Owner>>,
}

impl fmt::Debug for Fabric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fabric(..)")
    }
}

impl Fabric {
    /// The fabric of `machines` machines: their `ends`, machine by machine, and the `links` between
    /// them.
    pub(crate) fn new(ends: Vec<EndSpec>, links: Vec<LinkSpec>, seed: u64, machines: usize) -> Arc<Self> {
        let draws = Draws::new(&ends, seed, machines > 1);
        let on = |at: usize| links.iter().position(|l| l.ends.contains(&at));
        let wired = !links.is_empty() || ends.iter().any(|e: &EndSpec| !e.cards.is_empty());
        let ends = ends.into_iter().enumerate().map(|(at, spec)| End {
            spec,
            link: on(at),
            plugged: true,
            dark: false,
            unlit: false,
            pulled: 0,
            claims: BTreeSet::new(),
            joined: BTreeMap::new(),
            out: Line::default(),
            into: Line::default(),
            traffic: Traffic::default(),
        });
        let state = State {
            ends: ends.collect(),
            links: links
                .iter()
                .map(|spec| Link {
                    spec: spec.clone(),
                    learned: BTreeMap::new(),
                    cuts: BTreeMap::new(),
                    carried: 0,
                })
                .collect(),
            due: BTreeMap::new(),
            last: BTreeMap::new(),
            sent: 0,
            running: false,
            draws,
            scheduled: false,
            remarks: Vec::new(),
        };
        Arc::new(Self {
            wired,
            free: AtomicBool::new(wired),
            state: Mutex::new(state),
            owners: (0..machines).map(|_| OnceLock::new()).collect(),
        })
    }

    /// The first end of the machine at `machine`, and whether it has a link or a card that would
    /// speak on one.
    fn ends_of(&self, machine: usize) -> (usize, bool) {
        let s = self.lock();
        let first = s.ends.iter().take_while(|e| e.spec.machine < machine).count();
        let wired = |e: &End| e.spec.machine == machine && (e.link.is_some() || !e.spec.cards.is_empty());
        (first, s.ends.iter().any(wired))
    }

    fn serve(&self, machine: usize, owner: Owner) {
        let _ = self.owners[machine].set(owner);
    }

    /// Whether it joins several machines.
    const fn is_shared(&self) -> bool {
        self.owners.len() > 1
    }

    /// Cuts every way between a machine of `side` and one outside it since an instant, or ends their
    /// cuts, and returns how many ways there are.
    pub(crate) fn part(&self, side: &[usize], since: Option<u64>) -> usize {
        self.lock().set_parted(side, since)
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether what is due is handed over by whoever makes a call: there are links, and no
    /// scheduler.
    pub(crate) fn runs_free(&self) -> bool {
        self.free.load(Ordering::Relaxed)
    }

    /// The fabric's events for a scheduled run of seed `run`, if there is an end: its draws
    /// start again from that seed.
    pub(crate) fn events(self: &Arc<Self>, run: u64) -> Option<Travelling> {
        if !self.wired {
            return None;
        }
        self.free.store(false, Ordering::Relaxed);
        let mut s = self.lock();
        s.draws.restart(run);
        s.scheduled = true;
        drop(s);
        Some(Travelling(Arc::clone(self)))
    }

    /// When the next parcel arrives.
    fn next(&self) -> Option<u64> {
        if !self.wired {
            return None;
        }
        self.lock().due.first_key_value().map(|((at, _), _)| at.as_nanos())
    }

    /// Sends `parcel` from `end` at `now`, and answers when the last of it has left the end.
    fn send(&self, end: usize, parcel: Parcel, now: Timestamp) -> Timestamp {
        self.lock().send(end, parcel, now)
    }

    /// When `end`'s line is free for what is sent at `now`.
    fn line_free(&self, end: usize, now: Timestamp) -> Timestamp {
        self.lock().ends[end].out.free_at(now)
    }

    /// The largest packet and the longest queue of `end`'s link.
    fn bounds(&self, end: usize) -> (u32, Option<u64>) {
        let s = self.lock();
        let rules = s.ends[end].link.map(|l| s.links[l].spec.rules);
        rules.map_or((USUAL_MTU, None), |r| (r.mtu, r.queue.filter(|_| r.bandwidth.is_some())))
    }

    /// `end`'s owner has `address`.
    fn claim(&self, end: usize, address: LinkAddress) {
        self.lock().ends[end].claims.insert(address);
    }

    /// `end`'s owner no longer has `address`.
    fn disclaim(&self, end: usize, address: LinkAddress) {
        self.lock().ends[end].claims.remove(&address);
    }

    /// Whether the declared links lead from `end` to an owner of `address`, its own included.
    fn reaches(&self, end: usize, address: &LinkAddress) -> bool {
        let s = self.lock();
        let others = s.ends[end].link.into_iter().flat_map(|l| s.links[l].spec.ends.iter().copied());
        others.chain([end]).any(|e| s.ends[e].claims.contains(address))
    }

    /// The Ethernet address of the owner of `ip` on `end`'s link, or on a cable the far end's.
    fn mac_of(&self, end: usize, ip: Ipv4Addr) -> Option<[u8; 6]> {
        let s = self.lock();
        let link = &s.links[s.ends[end].link?].spec;
        let mac = |e: &End| e.claims.iter().find_map(|a| if let LinkAddress::Mac(m) = a { Some(*m) } else { None });
        let others = || link.ends.iter().filter(|e| **e != end).map(|e| &s.ends[*e]);
        let owner = others().find(|e| e.claims.contains(&LinkAddress::Ip(ip.into())));
        match owner {
            Some(owner) => mac(owner),
            None if !link.switch => others().next().and_then(mac),
            None => None,
        }
    }

    /// Asks the switch for `group` on `end` at `now`.
    fn join(&self, end: usize, group: LinkAddress, now: Timestamp) {
        let mut s = self.lock();
        let s = &mut *s;
        let delay = s.ends[end].link.map_or(Duration::ZERO, |l| s.links[l].spec.rules.join_delay.draw(s.draws.of(end, end)));
        s.ends[end].joined.entry(group).or_insert_with(|| later(now, delay));
    }

    /// Takes `group` back from the switch on `end`.
    fn leave(&self, end: usize, group: LinkAddress) {
        self.lock().ends[end].joined.remove(&group);
    }

    /// Hands over every parcel that has arrived by `now`, and returns how many there were and whose.
    /// While another thread does, that one hands over the rest.
    fn run(&self, now: u64) -> Fired {
        let mut fired = Fired::default();
        while let Some((at, transit)) = self.arrival(Timestamp::from_nanos(now), fired.events == 0) {
            let machine = self.hand_over(at, transit);
            fired = fired.and(Fired::on(machine, 1));
        }
        self.tell();
        fired
    }

    /// The next parcel that has arrived by `now` and is not lost; `first`, the caller begins to
    /// hand over, and may find another thread at it.
    fn arrival(&self, now: Timestamp, first: bool) -> Option<(Timestamp, Transit)> {
        let mut s = self.lock();
        if first && mem::replace(&mut s.running, true) {
            return None;
        }
        while let Some(entry) = s.due.first_entry().filter(|e| e.key().0 <= now) {
            let ((at, _), transit) = entry.remove_entry();
            if s.ends[transit.to].dark {
                s.lost(transit.from, &transit.parcel, at, "the machine it was for has no power");
                continue;
            }
            if transit.breaks.is_none() || s.breaks(transit.from, transit.to) == transit.breaks {
                s.ends[transit.to].traffic.arrived += 1;
                return Some((at, transit));
            }
            s.lost(transit.from, &transit.parcel, at, "the link broke while it was on the way");
        }
        s.running = false;
        None
    }

    /// Offers a parcel to each owner of its end in turn; returns whose end it is.
    fn hand_over(&self, at: Timestamp, transit: Transit) -> MachineId {
        let end = transit.to;
        let (machine, on, port) = {
            let s = self.lock();
            let spec = &s.ends[end].spec;
            let speak = |(_, speaks): &&(usize, &'static [&'static str])| speaks.contains(&transit.parcel.protocol());
            (spec.machine, spec.cards.iter().filter(speak).map(|(card, _)| *card).collect::<Vec<_>>(), spec.port)
        };
        let Some(owner) = self.owners[machine].get() else { return MachineId::NONE };
        let mut left = Some(transit.parcel);
        for card in on {
            let Some(parcel) = left.take() else { return owner.id };
            left = owner.offer(card, end, parcel, at);
        }
        let Some(parcel) = left else { return owner.id };
        if let (Some(port), Body::Frame(bytes), Some((network, at))) = (port, &parcel.body, owner.network(at)) {
            network.take(port, parcel.queue, bytes, parcel.returned, at);
            return owner.id;
        }
        // The kernel behind a port speaks TCP.
        if let (Some(_), Some(segment), Some((network, (at, _)))) = (port, parcel.value::<Segment>(), owner.network(at)) {
            network.take_segment(segment, at);
            return owner.id;
        }
        let mut s = self.lock();
        s.ends[end].traffic.unclaimed += 1;
        let line = format!("{}: nobody took a {} parcel from {} to {}", s.ends[end].spec.name, parcel.protocol(), parcel.from, parcel.to);
        s.remark(end, line);
        owner.id
    }

    fn tell(&self) {
        let remarks = mem::take(&mut self.lock().remarks);
        for (machine, line) in remarks {
            if let Some(owner) = self.owners[machine].get() {
                owner.journal.record_text("links", "parcel", line);
            }
        }
    }

    /// An address that two ends of one link both have, with the link's key and the ends' names.
    pub(crate) fn twice(&self) -> Option<(String, LinkAddress, [String; 2])> {
        let s = self.lock();
        for link in &s.links {
            let ends = &link.spec.ends;
            for (i, a) in ends.iter().enumerate() {
                for b in &ends[i + 1..] {
                    let (a, b) = (&s.ends[*a], &s.ends[*b]);
                    if let Some(address) = a.claims.intersection(&b.claims).next() {
                        return Some((link.spec.key.clone(), *address, [a.spec.name.clone(), b.spec.name.clone()]));
                    }
                }
            }
        }
        None
    }

    /// What the world's end says of links that were to hurt what they carry, and carried nothing.
    pub(crate) fn unmet(&self) -> Vec<String> {
        self.tell();
        let s = self.lock();
        let idle = s.links.iter().filter(|l| l.carried == 0 && l.spec.rules.hurts());
        idle.map(|l| {
            format!(
                "{}: nothing was sent over the link, so nothing could be lost, late or damaged on it; remove what it declares of that",
                l.spec.key
            )
        })
        .collect()
    }
}

/// What is on its way, as a scheduled run's events.
pub(crate) struct Travelling(Arc<Fabric>);

impl Events for Travelling {
    fn next(&self) -> Option<u64> {
        self.0.next()
    }
    fn fire(&mut self, now: u64) -> Fired {
        firing(|| self.0.run(now))
    }
    fn says(&self) -> Option<String> {
        self.0.is_shared().then(|| self.0.lock().to_string())
    }
}

impl State {
    /// How often the way from one end to the other broke; `None` while it is broken.
    fn breaks(&self, from: usize, to: usize) -> Option<u64> {
        let link = &self.links[self.ends[from].link?];
        let cut = link.cuts.get(&(from, to)).copied().unwrap_or_default();
        let (a, b) = (&self.ends[from], &self.ends[to]);
        (cut.since.is_none() && a.plugged && b.plugged).then_some(cut.times + a.pulled + b.pulled)
    }

    /// Writes `line` into the record of `end`'s machine.
    fn remark(&mut self, end: usize, line: String) {
        self.remarks.push((self.ends[end].spec.machine, line));
    }

    fn lost(&mut self, from: usize, parcel: &Parcel, at: Timestamp, why: &str) {
        self.ends[from].traffic.lost += 1;
        let line = format!(
            "{}: lost at {at}, {} bytes of {} from {} to {}: {why}",
            self.ends[from].spec.name,
            parcel.wire_len,
            parcel.protocol(),
            parcel.from,
            parcel.to
        );
        self.remark(from, line);
    }

    /// The ends a parcel goes to: what a cable joins, or what the switch knows of the address.
    fn receivers(&mut self, from: usize, link: usize, parcel: &Parcel, now: Timestamp) -> Vec<usize> {
        let Link { spec, learned, .. } = &mut self.links[link];
        let others = || spec.ends.iter().copied().filter(|e| *e != from);
        if !spec.switch {
            return if spec.ends.len() == 1 { Vec::from([from]) } else { others().collect() };
        }
        if !parcel.from.is_group() {
            learned.insert(parcel.from, from);
        }
        if parcel.to.is_group() {
            let every = parcel.to == LinkAddress::Mac([0xff; 6]);
            // An end of the kernel's asks for its groups; a card's filters them itself.
            let wants = |e: &usize| every || self.ends[*e].spec.port.is_none() || self.ends[*e].joined.get(&parcel.to).is_some_and(|since| *since <= now);
            return others().filter(wants).collect();
        }
        let heard = learned.get(&parcel.to).copied();
        let owner = heard.or_else(|| others().find(|e| self.ends[*e].claims.contains(&parcel.to)));
        match owner {
            Some(owner) => others().filter(|e| *e == owner).collect(),
            // Nobody knows the address, so it goes to every end.
            None => others().collect(),
        }
    }

    fn send(&mut self, from: usize, parcel: Parcel, now: Timestamp) -> Timestamp {
        self.ends[from].traffic.sent += 1;
        if self.ends[from].dark {
            self.lost(from, &parcel, now, "its machine has no power");
            return now;
        }
        let is_message = matches!(parcel.body, Body::Message { .. });
        if is_message && self.ends[from].claims.contains(&parcel.to) {
            // It turns round inside the card, which takes its own time.
            self.travel((from, from), None, &parcel, (now, now));
            return now;
        }
        let Some(link) = self.ends[from].link else {
            self.lost(from, &parcel, now, "the end has no link");
            return now;
        };
        let rules = self.links[link].spec.rules;
        if parcel.unit > rules.mtu {
            self.ends[from].traffic.refused += 1;
            self.lost(from, &parcel, now, &format!("a packet of {} bytes is over the link's MTU of {}", parcel.unit, rules.mtu));
            return now;
        }
        if !self.carrier(from) {
            self.lost(from, &parcel, now, "there is no carrier");
            return now;
        }
        let Some(left) = self.ends[from].out.take(now, parcel.wire_len, &rules) else {
            self.lost(from, &parcel, now, "the line's queue is full");
            return now;
        };
        self.links[link].carried += 1;
        for to in self.receivers(from, link, &parcel, now) {
            self.carry((from, to), link, &parcel, left);
        }
        left
    }

    /// One receiver's copy of a parcel that left its sender at `left`.
    fn carry(&mut self, (from, to): (usize, usize), link: usize, parcel: &Parcel, left: Timestamp) {
        let LinkSpec { rules, switch, .. } = self.links[link].spec;
        let is_frame = matches!(parcel.body, Body::Frame(_));
        let breaks = self.breaks(from, to);
        if breaks.is_none() {
            return self.lost(from, parcel, left, "the link is cut");
        }
        // The switch has the parcel whole before it sends it on.
        let reached = if switch { self.ends[to].into.take(left, parcel.wire_len, &rules) } else { Some(left) };
        let Some(reached) = reached else {
            return self.lost(from, parcel, left, "the switch's queue is full");
        };
        let loss = u64::from(rules.loss) + if is_frame { u64::from(rules.frames.loss) } else { 0 };
        if self.chance((from, to), loss) {
            return self.lost(from, parcel, left, "by the link's own loss");
        }
        let mut copies = 1;
        let mut parcel = parcel.clone();
        if is_frame {
            copies += u32::from(self.chance((from, to), rules.frames.duplicate.into()));
            if self.chance((from, to), rules.slips_past.into())
                && let Body::Frame(bytes) = &mut parcel.body
            {
                let mut changed = bytes.to_vec();
                let (byte, bit) = slip_past(&mut changed, self.draws.of(from, to));
                *bytes = changed.into();
                let line = format!(
                    "{}: bit {bit} of byte {byte} flipped in a frame from {} to {}, and no checksum shows it",
                    self.ends[from].spec.name, parcel.from, parcel.to
                );
                self.remark(from, line);
            }
        }
        for _ in 0..copies {
            let latency = self.latency((from, to), rules);
            let least = if parcel.returned > 1 { TURN_ROUND } else { Duration::ZERO };
            let at = later(reached, latency.max(least));
            self.travel((from, to), breaks, &parcel, (left, at));
            if is_frame && rules.frames.reorder > 0 {
                self.overtake(from, to, parcel.flow, rules.frames.reorder);
            }
        }
    }

    /// Puts a parcel that left at `left` on its way, to arrive at `at` and not before the one of its flow ahead of it,
    /// unless the way broke more than `breaks` times by then.
    fn travel(&mut self, (from, to): (usize, usize), breaks: Option<u64>, parcel: &Parcel, (left, at): (Timestamp, Timestamp)) {
        let flow = (from, to, parcel.flow);
        let at = self.last.get(&flow).map_or(at, |last| at.max(*last));
        if self.last.len() >= FLOWS {
            let first = self.due.first_key_value().map_or(at, |((t, _), _)| *t);
            self.last.retain(|_, last| *last >= first);
        }
        self.last.insert(flow, at);
        self.sent += 1;
        let transit = Transit {
            from,
            to,
            parcel: parcel.clone(),
            left,
            breaks,
            overtaken: 0,
        };
        self.due.insert((at, self.sent), transit);
    }

    /// Lets the newest parcel of a flow arrive in the place of one up to `most` before it, each of
    /// those in the place of the next.
    fn overtake(&mut self, from: usize, to: usize, flow: u64, most: u8) {
        let same = |t: &Transit| (t.from, t.to, t.parcel.flow) == (from, to, flow);
        let mut places: Vec<(Timestamp, u64)> = self.due.iter().rev().filter(|(_, t)| same(t)).take(usize::from(most) + 1).map(|(at, _)| *at).collect();
        let may = places.iter().skip(1).take_while(|at| self.due[*at].overtaken < most).count();
        let ahead = usize::try_from(self.draws.of(from, to).below(may as u64 + 1)).unwrap_or(0);
        places.truncate(ahead + 1);
        for pair in places.windows(2) {
            let [late, early] = pair else { continue };
            let (Some(a), Some(b)) = (self.due.remove(late), self.due.remove(early)) else { continue };
            self.due.insert(*early, a);
            self.due.insert(*late, Transit { overtaken: b.overtaken + 1, ..b });
        }
    }

    fn chance(&mut self, (from, to): (usize, usize), parts: u64) -> bool {
        parts > 0 && self.draws.of(from, to).below(WHOLE.into()) < parts
    }

    /// The time a parcel from `from` takes: what the link declares; else what the end does, where
    /// the run is scheduled, and none where threads run free.
    fn latency(&mut self, (from, to): (usize, usize), rules: LinkRules) -> Duration {
        match rules.latency {
            Some(declared) => declared.draw(self.draws.of(from, to)),
            None if self.scheduled => self.ends[from].spec.latency.draw(self.draws.of(from, to)),
            None => Duration::ZERO,
        }
    }

    /// Cuts the way from one end to the other, or ends its cut. `false`: no link leads there.
    fn set_cut(&mut self, (from, to): (usize, usize), since: Option<u64>) -> bool {
        let Some(link) = self.ends[from].link else { return false };
        let Link { spec, cuts, .. } = &mut self.links[link];
        // Only a plug that turns everything round leads from an end to itself.
        if !spec.ends.contains(&to) || (from == to && spec.ends.len() > 1) {
            return false;
        }
        let cut = cuts.entry((from, to)).or_default();
        cut.times += u64::from(since.is_some() && cut.since.is_none());
        // A second cut of what is cut changes nothing.
        cut.since = since.and(cut.since.or(since));
        true
    }

    /// Cuts every way between a machine of `side` and one outside it, or ends their cuts, and
    /// returns how many ways there are.
    fn set_parted(&mut self, side: &[usize], since: Option<u64>) -> usize {
        let inside: Vec<bool> = self.ends.iter().map(|e| side.contains(&e.spec.machine)).collect();
        let pairs = (0..inside.len()).flat_map(|from| (0..inside.len()).map(move |to| (from, to)));
        pairs.filter(|&(from, to)| inside[from] != inside[to] && self.set_cut((from, to), since)).count()
    }

    /// The end of that name. A machine's name alone is its one end, as where a link is declared.
    fn named(&self, name: &str) -> Option<usize> {
        let of_machine = |e: &End| e.spec.name.strip_prefix(name).is_some_and(|port| port.starts_with('.'));
        self.ends.iter().position(|e| e.spec.name == name).or_else(|| {
            let mut its = self.ends.iter().enumerate().filter(|(_, e)| of_machine(e));
            its.next().filter(|_| its.next().is_none()).map(|(at, _)| at)
        })
    }

    /// The ends' names, for an error.
    fn names(&self) -> String {
        self.ends.iter().map(|e| e.spec.name.to_string()).collect::<Vec<_>>().join(", ")
    }
}

/// The instant `d` after `t`, the latest instant when past it.
fn later(t: Timestamp, d: Duration) -> Timestamp {
    t.checked_add(d).unwrap_or(Timestamp::MAX)
}
