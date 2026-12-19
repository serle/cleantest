//! The host that SPDK names to a drive's target: the machine the program runs on.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use cleantest_contract::several::PowerOff;
use devlib_spdk::abi::spdk_nvme_ctrlr_opts;

use super::run;

/// The entry the program calls.
#[devlib::table(library = devlib_spdk::Spdk)]
struct Spdk {
    spdk_nvme_ctrlr_get_default_ctrlr_opts: _,
}

/// A target that is shared keeps its reservations by the host's identifier, so two machines of one
/// identifier would each take the other's for its own. A machine keeps it when it boots.
#[test]
fn a_host_s_identifier_is_its_machine_s() {
    const WORLD: &str = "{ libraries: { libspdk_nvme.so.17.0: {} } }";
    let told = Arc::new(Mutex::new(Vec::new()));
    let hears = Arc::clone(&told);
    run(1, [WORLD; 2], move |machines| {
        let ask = |machine: &str, start: &str| {
            let says = Arc::clone(&hears);
            machines
                .start(machine, start, move |w| {
                    let spdk = Spdk::resolve(&w).expect("the world has SPDK");
                    let mut opts = spdk_nvme_ctrlr_opts::default();
                    // SAFETY: a place for the structure, whose size is said.
                    unsafe { spdk.spdk_nvme_ctrlr_get_default_ctrlr_opts(&raw mut opts, size_of::<spdk_nvme_ctrlr_opts>()) };
                    let name: String = opts.hostnqn.iter().take_while(|c| **c != 0).map(|c| char::from(c.cast_unsigned())).collect();
                    says.lock().expect("whole").push((name, opts.extended_host_id));
                })
                .value();
        };
        ask("a", "first");
        ask("b", "first");
        ask("b", "second");
        machines.power_off("b", PowerOff::default());
        machines.boot("b");
        ask("b", "first");
    });
    let told = told.lock().expect("whole");
    let [a, b, again, booted] = &told[..] else { panic!("{told:?}") };
    assert!(a.0 != b.0 && a.1 != b.1, "{told:?}");
    assert_eq!([again, booted], [b, b]);
    let digits: BTreeSet<String> = told.iter().map(|(name, _)| name.rsplit(':').next().unwrap_or_default().replace('-', "")).collect();
    let bytes: BTreeSet<String> = told.iter().map(|(_, id)| format!("{:032x}", u128::from_be_bytes(*id))).collect();
    assert_eq!(digits, bytes, "the name and the identifier are one");
}
