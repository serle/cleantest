//! What the real cards were seen to do that the driver library's own facts
//! ([`ProviderFacts`](devlib_ibverbs::ProviderFacts)) do not say ([`Measured`]). The simulated
//! cards do it, and the conformance cases compare with it.

use core::time::Duration;

#[cfg(feature = "conformance")]
use devlib_ibverbs::Provider;

/// How a provider behaves where the verbs leave it open, beside its `ProviderFacts`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Measured {
    /// How long a request to a peer that answers nothing takes to fail on a connection with
    /// `retry_cnt` 0, the least and the most of the samples, at every `timeout` from 5 to 14.
    /// `None` where it never does: no completion, and no event, says so.
    pub(crate) unretried: Option<(Duration, Duration)>,
    /// With its port down, a pair connected to another of the same port never fails: its
    /// requests wait for good, and do not go when the port is back.
    pub(crate) own_port_waits: bool,
    /// A queue armed for any completion while one waits in it tells its channel at once. This
    /// says whether it does so again for a completion it told of before; without it, only for
    /// one added since.
    pub(crate) tells_again: bool,
    /// An event of a kind the verbs' header does not name comes before each of the port's.
    pub(crate) unnamed_event: Option<u32>,
}

impl Measured {
    /// What was measured of `provider`; `None` for one no card of which was run.
    #[cfg(feature = "conformance")]
    pub(crate) const fn of(provider: Provider) -> Option<&'static Self> {
        match provider {
            Provider::Mlx5 => Some(&Self::MLX5),
            Provider::Irdma => Some(&Self::IRDMA),
            Provider::Other(_) => None,
        }
    }

    /// `mlx5`, on a ConnectX-6 Lx.
    pub(crate) const MLX5: Self = Self {
        unretried: Some((Duration::from_millis(226), Duration::from_millis(262))),
        own_port_waits: true,
        tells_again: false,
        unnamed_event: Some(20),
    };

    /// `irdma`, on an E810.
    pub(crate) const IRDMA: Self = Self {
        unretried: None,
        own_port_waits: false,
        tells_again: true,
        unnamed_event: None,
    };
}
