//! A blotter of resting SPX option orders whose day orders expire at the session close. It
//! reads the calendar time only through its world (`Os::clock_gettime`): production writes `Blotter::new(close)` and runs
//! on the real machine (`Host`); a scenario builds it in the test's world from `sut:`.
use cleantest_contract::{Report, Sink, sut, verb};
use serde::Deserialize;
use worldports::{Os, WallClockId, WallTime, World};
use worldports_host::Host;

/// How long an order rests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Report)]
#[serde(rename_all = "snake_case")]
pub enum Tif {
    /// Until the session close.
    Day,
    /// Until cancelled.
    Gtc,
}

/// An order to rest.
#[derive(Clone, Copy, Debug, Deserialize, Report)]
pub struct Order {
    /// The limit price.
    pub price: f64,
    /// Contracts.
    pub qty: u32,
    /// How long it rests.
    pub tif: Tif,
}

/// A resting order and whether it is still live at the world's calendar time.
#[derive(Clone, Copy, Debug, Report)]
pub struct Resting {
    /// The blotter's id for it.
    pub id: u64,
    /// The order.
    pub order: Order,
    /// Still live: a day order stops at the close.
    pub live: bool,
}

/// A blotter's configuration: `sut:` in a scenario.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlotterConfig {
    /// The session close: day orders stop here.
    pub close: WallTime,
}

/// Resting orders, expiring day orders at `close`. Its report is `close`, and `orders` each
/// marked live as of the world's calendar time.
#[derive(Debug)]
pub struct Blotter<W: World = Host> {
    w: W,
    /// The session close: day orders stop here.
    pub close: WallTime,
    orders: Vec<Resting>,
}

impl<W: World> Report for Blotter<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("close", &self.close).entry("orders", &self.orders());
        });
    }
}

impl Blotter {
    /// Creates an empty blotter on the real machine, closing at `close`.
    #[must_use]
    pub fn new(close: WallTime) -> Self {
        Self::in_world(Host, BlotterConfig { close })
    }
}

impl<W: World> Blotter<W> {
    /// Returns the world it runs in.
    #[must_use]
    pub fn world(&self) -> &W {
        &self.w
    }
    /// Returns `true` when order `id` is still live now.
    #[must_use]
    pub fn is_live(&self, id: u64) -> bool {
        self.orders.iter().any(|r| r.id == id && self.live_now(&r.order))
    }
    /// Returns the orders, each marked live or not as of now.
    #[must_use]
    pub fn orders(&self) -> Vec<Resting> {
        self.orders.iter().map(|r| Resting { live: self.live_now(&r.order), ..*r }).collect()
    }
    fn live_now(&self, o: &Order) -> bool {
        o.tif == Tif::Gtc || self.w.os().clock_gettime(WallClockId::Realtime) < self.close
    }
}

/// Its `Report` is written by hand, so the block names the field that holds the world.
#[sut(world = w)]
impl<W: World> Blotter<W> {
    /// Creates an empty blotter in world `w`, closing at the session's close.
    #[must_use]
    pub fn in_world(w: W, session: BlotterConfig) -> Self {
        Self {
            w,
            close: session.close,
            orders: vec![],
        }
    }
    /// Rests an order and returns its id.
    ///
    /// # Panics
    ///
    /// Never: an order count fits in `u64`.
    #[verb]
    pub fn place(&mut self, order: Order) -> u64 {
        let id = u64::try_from(self.orders.len()).expect("invariant: an order count fits in u64") + 1;
        self.orders.push(Resting { id, order, live: true });
        id
    }
}
