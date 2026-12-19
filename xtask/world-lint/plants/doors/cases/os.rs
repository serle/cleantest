//! The planted cases: `os.epsilon` has none, `os.delta` only a hardware-gated one, one case
//! names a door that does not exist, and one names a resource's method that does not.

/// Doors: `os.alpha`, `os.beta`, os.gamma, `os.provided`, `os.eta`, `os.lambda`, `os.iota`, `os.kappa`, `os.mu`, `os.nu`, `os.xi`, `os.omicron`, `os.pi`, `os.rho`, `os.sigma`, `os.tau`, `os.phi`, `os.upsilon`, `os.chi`, `os.psi`, `random.theta`, `random.stigma`.
#[test]
fn every_side() {}

/// Doors: os.delta.
#[test]
#[cfg_attr(not(feature = "test_hw"), ignore = "needs the hardware")]
fn on_hardware() {}

/// Doors: os.nonexistent
#[test]
fn misspelt() {}

/// Resources: `mapping.zero`, `mapping.nonesuch`.
#[test]
fn of_a_resource() {}

/// Not a case: no doors line.
#[test]
fn other() {}
