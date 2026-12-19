//! `cargo xtask world-lint --plants`: every check of the lane against planted violations, each
//! of which it must catch, and planted non-violations, each of which it must pass.
//!
//! The plants live in `xtask/world-lint/plants/` (two crates, a workspace of tokio's users and
//! one reaching a crate under a world end, copied under the target directory to build, and a
//! planted world with a planted contract for the door-pair check) and, for the source scan and the contract's lint, here
//! (a std call appended to a copy of the resolved `worldports`).

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use super::{
    Inputs, clippy, contract, data,
    data::{Allowed, Class, DoorsConfig, Lane, NmProof, Part},
    deny, dependency_problems, doors,
    methods::Contract,
    pin_problems, scan,
};
use crate::{error::Error, files::copy_dir, metadata};

/// Runs every plant; fails unless each is caught and each twin passes.
///
/// # Errors
///
/// Returns [`Error::WorldLintFailed`] with the number of missed plants.
pub(crate) fn run(root: &Path, inputs: &Inputs, jobs: Option<u32>) -> Result<(), Error> {
    let plants = data::data_dir().join("plants");
    let work = clippy::work_dir(root).join("plants");
    let mut missed = Vec::new();
    let mut report = |what: &str, caught: bool, detail: String| {
        println!(
            "  {} {what}{}",
            if caught { "caught" } else { "MISSED" },
            if detail.is_empty() { String::new() } else { format!(": {detail}") }
        );
        if !caught {
            missed.push(what.to_owned());
        }
    };

    println!("world-lint --plants: 1. the generated list");
    let shipped = &inputs.shipped;
    let dropped: String = shipped.lines().filter(|l| !l.contains("\"libc::getpid\"")).map(|l| format!("{l}\n")).collect();
    let diff = deny::diff(&dropped, shipped);
    report(
        "a shipped list missing `libc::getpid` differs from the regenerated one",
        diff.iter().any(|d| d.contains("libc::getpid")),
        diff.join(" "),
    );
    let mut stale_ex = inputs.exclusions.clone();
    stale_ex.push(data::Exclusion {
        reason: "plant".into(),
        items: vec!["libc::no_such_function".into()],
    });
    let u = deny::Universe {
        candidates: Vec::new(),
        inputs: Vec::new(),
    };
    let (_, stale) = deny::apply(&u, &stale_ex[stale_ex.len() - 1..], &inputs.sources);
    report("an exclusion naming no export is stale", stale.contains(&"libc::no_such_function".to_owned()), String::new());
    let mut old = inputs.sources.clone();
    if let Some(libc) = old.crates.iter_mut().find(|c| c.name == "libc") {
        libc.version = "0.2.0".into();
    }
    let pins = pin_problems(root, &old)?;
    report("a pin behind Cargo.lock's version", pins.iter().any(|p| p.contains("libc")), pins.join(" "));
    let listed = deny::listed_paths(shipped);
    let excerpt = "disallowed-methods = [\n    { path = \"std::fs::read\" },\n    { path = \"std::fs::no_such_door\" },\n]\n";
    let off: Vec<String> = deny::listed_paths(excerpt).into_iter().filter(|p| !listed.contains(p)).collect();
    report("an excerpt listing a path the list does not hold", off == ["std::fs::no_such_door"], off.join(" "));

    println!("world-lint --plants: 2. the lint (clippy with the generated list)");
    let crate_dir = copy_plant(&plants.join("calls"), &work.join("calls"))?;
    let run = clippy::run(&crate_dir.join("Cargo.toml"), &[], &data::data_dir(), false, &[], jobs)?;
    if let Some(e) = run.errors.first() {
        report("the planted crate builds", false, e.message.clone());
    }
    let src = fs::read_to_string(crate_dir.join("src/lib.rs")).map_err(Error::io(crate_dir.join("src/lib.rs")))?;
    let flagged: BTreeSet<u64> = run.denied.iter().filter(|f| f.file.ends_with("lib.rs")).map(|f| f.line).collect();
    for (i, line) in src.lines().enumerate() {
        let n = i as u64 + 1;
        let call = line.trim().split(';').next().unwrap_or_default().trim().to_owned();
        if line.ends_with("// PLANT") {
            report(&format!("line {n}: `{call}`"), flagged.contains(&n), String::new());
        } else if line.ends_with("// PASS") {
            report(&format!("line {n} passes: `{call}`"), !flagged.contains(&n), String::new());
        }
    }
    report(
        "every entry of the list resolves (no clippy warning on the configuration)",
        run.on_conf.is_empty(),
        run.on_conf.values().cloned().collect::<Vec<_>>().join("; "),
    );

    let meta = metadata::resolved(&root.join("Cargo.toml"))?;
    let contract = "worldports";
    let found = match meta["packages"].as_array().into_iter().flatten().find(|p| p["name"] == contract) {
        Some(p) => {
            let dir = Path::new(p["manifest_path"].as_str().unwrap_or_default()).parent().map(Path::to_path_buf).unwrap_or_default();
            let copy = contract::copy_crate(root, &dir, &contract::work_dir(root).join(contract))?;
            let lib = copy.dir.join("src/lib.rs");
            let text = fs::read_to_string(&lib).map_err(Error::io(&lib))?;
            write(
                &lib,
                &format!("{text}\n/// Planted.\npub fn planted_pid() -> u32 {{\n    std::process::id()\n}}\n/// Planted.\npub fn planted_note() {{\n    eprintln!(\"note\");\n}}\n"),
            )?;
            // The lane's own list of the contract's calls is applied, as the lane applies it: a
            // call planted elsewhere in the crate is not one it names.
            contract::unallowed(contract, &contract::lint(&copy, contract, jobs)?, &inputs.lane.contract_calls)
        }
        None => vec![format!("{contract}: not in the workspace's resolved graph")],
    };
    report(
        "a std call planted in the contract (`std::process::id` in `worldports`)",
        found.iter().any(|f| f.contains("src/lib.rs") && f.contains("std::process::id")),
        found.join(" | "),
    );
    report(
        "a print macro planted in the contract (`eprintln!` in `worldports`)",
        found.iter().any(|f| f.contains("src/lib.rs") && (f.contains("eprintln!") || f.contains("stderr"))),
        found.join(" | "),
    );
    report(
        "the calls the lane file names are the calls the contract makes: nothing else is found, and no entry is stale",
        found.iter().all(|f| f.contains("src/lib.rs")),
        found.join(" | "),
    );
    let named = [data::ContractCalls {
        package: contract.to_owned(),
        file: "src/named.rs".into(),
        calls: vec!["std::thread::spawn".into(), "std::process::exit".into()],
        why: "plant".into(),
    }];
    let at = |file: &str, call: &str| contract::Found {
        file: file.to_owned(),
        line: 1,
        call: call.to_owned(),
        message: format!("use of a disallowed method `{call}`"),
    };
    let sorted = contract::unallowed(contract, &[at("src/named.rs", "std::thread::spawn"), at("src/other.rs", "std::thread::spawn")], &named);
    report(
        "a call the lane file names in one file is still a finding in another",
        sorted.iter().any(|p| p.contains("src/other.rs")) && !sorted.iter().any(|p| p.contains("src/named.rs:")),
        sorted.join(" | "),
    );
    report(
        "a named call the crate does not make is stale (`std::process::exit`)",
        sorted
            .iter()
            .any(|p| p.contains("names `std::process::exit` in worldports/src/named.rs, which the crate does not call there")),
        sorted.join(" | "),
    );

    println!("world-lint --plants: 3. the dependency allowlist");
    let deps_dir = copy_plant(&plants.join("deps"), &work.join("deps"))?;
    let lane = |suts: &[&str], adapters: &[&str], nm_proofs: &[(&str, &str)]| Lane {
        suts: suts.iter().map(|s| (*s).to_owned()).collect(),
        adapters: adapters.iter().map(|s| (*s).to_owned()).collect(),
        nm_proofs: nm_proofs
            .iter()
            .map(|(sut, bin)| NmProof {
                sut: (*sut).to_owned(),
                bin: (*bin).to_owned(),
            })
            .collect(),
        ..Lane::default()
    };
    let found = dependency_problems(&deps_dir.join("Cargo.toml"), "world-lint-plant-deps", &lane(&["world-lint-plant-deps"], &[], &[]), &inputs.allow, jobs)?;
    for (what, needle) in [
        ("a wrapped crate (`socket2`)", "`socket2` reaches the kernel"),
        ("an unlisted crate (`tempfile`)", "`tempfile` is not on the allowlist"),
        (
            "tokio's `net` turned on by the SUT",
            "`tokio` feature `net` reaches the kernel outside the world (world-lint-plant-deps -> tokio feature \"net\")",
        ),
    ] {
        report(what, found.iter().any(|f| f.contains(needle)), String::new());
    }
    report("`libc` passes", !found.iter().any(|f| f.contains("`libc`")), String::new());
    report("tokio's `rt` passes", !found.iter().any(|f| f.contains("feature `rt`")), String::new());
    report("a dev-dependency (`memmap2`) is not production", !found.iter().any(|f| f.contains("`memmap2`")), String::new());

    let tokio_dir = copy_plant(&plants.join("tokio"), &work.join("tokio"))?;
    let manifest = tokio_dir.join("Cargo.toml");
    let mut tokio = |what: &str, sut: &str, lane: Lane, needle: Option<&str>| -> Result<(), Error> {
        let found = dependency_problems(&manifest, sut, &lane, &inputs.allow, jobs)?;
        let caught = match needle {
            Some(n) => found.iter().any(|f| f.contains(n)),
            None => found.is_empty(),
        };
        report(what, caught, found.join(" | "));
        Ok(())
    };
    let adapter = "cleantest-plant-tokio";
    let via = "world-lint-plant-via-adapter";
    tokio("tokio's `net` and `time` through a listed adapter crate pass", via, lane(&[via], &[adapter], &[]), None)?;
    tokio(
        "the same adapter, unlisted, is refused",
        via,
        lane(&[via], &[], &[]),
        Some("`tokio` feature `net` reaches the kernel outside the world (world-lint-plant-via-adapter -> cleantest-plant-tokio -> tokio feature \"net\")"),
    )?;
    let third = "world-lint-plant-thirdparty";
    tokio(
        "a third-party crate turning on tokio's `net` (hyper-util's `client-legacy`)",
        third,
        lane(&[third], &[], &[]),
        Some("hyper-util feature \"client-legacy\" -> tokio feature \"net\""),
    )?;
    let direct = "world-lint-plant-direct";
    tokio(
        "tokio's `time` turned on by the SUT, with no proof",
        direct,
        lane(&[direct], &[], &[]),
        Some("`tokio` feature `time` reaches the kernel outside the world"),
    )?;
    tokio(
        "the same, with an `nm` proof its release binary calls no timer, passes",
        direct,
        lane(&[direct], &[], &[(direct, "clean")]),
        None,
    )?;
    tokio(
        "the same, with a release binary that sleeps on tokio's timer, fails its proof",
        direct,
        lane(&[direct], &[], &[(direct, "sleeps")]),
        Some("the nm proof fails: release binary `sleeps` instantiates `tokio::time::sleep::sleep`"),
    )?;

    let dedupe_dir = copy_plant(&plants.join("dedupe"), &work.join("dedupe"))?;
    let sut = "world-lint-plant-dedupe";
    let mut allow = inputs.allow.clone();
    allow.push(Allowed {
        package: "world-lint-plant-shared".into(),
        class: Class::Pure,
        kernel_features: Vec::new(),
        entry_points: Vec::new(),
        why: "planted: a crate under the world end, listed so only its dependencies are judged".into(),
    });
    let via_world = Lane {
        world: vec!["world-lint-plant-aworld".to_owned()],
        ..lane(&[sut], &[], &[])
    };
    let found = dependency_problems(&dedupe_dir.join("Cargo.toml"), sut, &via_world, &allow, jobs)?;
    report(
        "a wrapped crate (`socket2`) under a crate the SUT also reaches under a world end",
        found
            .iter()
            .any(|f| f.contains("`socket2` reaches the kernel (world-lint-plant-dedupe -> world-lint-plant-shared -> socket2)")),
        found.join(" | "),
    );

    println!("world-lint --plants: 4. the source scan");
    let rules = scan::Rules {
        libc_symbols: inputs.libc_symbols(),
        provider_module: Some("sim".into()),
    };
    for (what, module, text, needle) in SCAN_PLANTS {
        let found = scan::scan_text(Path::new("plant.rs"), text, &module.iter().map(|m| (*m).to_owned()).collect::<Vec<_>>(), &rules)?;
        let caught = match needle {
            Some(n) => found.iter().any(|f| f.what.contains(n)),
            None => found.is_empty(),
        };
        report(what, caught, found.iter().map(|f| f.what.clone()).collect::<Vec<_>>().join(" | "));
    }

    println!("world-lint --plants: 5. the door pairs");
    let contract: Contract = data::load(&plants.join("doors/contract.yaml"))?;
    let planted = doors::check(&plants, &planted_doors("hosted.rs", "served.yaml"), &contract)?;
    for (what, needle) in [
        ("a door without its `SimWorld` answer (`os.gamma`)", "os.gamma: missing its `SimWorld` answer"),
        ("a door without a case (`os.epsilon`)", "os.epsilon: missing a conformance case"),
        ("a case naming no door (`os.nonexistent`)", "`os.nonexistent`, which is no door"),
        ("a catalogue entry no part's trait has (`os.zeta`)", "the catalogue names `os.zeta`, which no part's trait has"),
        (
            "a contract method left to `Unsupported` (`os.eta`)",
            "os.eta: missing its `SimWorld` answer (it is left to the contract's `Unsupported`)",
        ),
        (
            "a required method written as a refusal (`os.lambda`, a body answering `unsupported()`)",
            "os.lambda: missing its `SimWorld` answer (the method it writes only answers `Unsupported`)",
        ),
        (
            "a required method written as a refusal (`os.omicron`, a body naming `ErrorKind::Unsupported`)",
            "os.omicron: missing its `SimWorld` answer (the method it writes only answers `Unsupported`)",
        ),
        (
            "a `Kernel` method `SimKernel` neither writes nor admits (`knock`, reached by `os.iota`)",
            "os.iota: missing its `SimWorld` answer (its pass-through reaches `Kernel::knock`, which `SimKernel` neither writes nor admits)",
        ),
        (
            "a forwarded call a kernel is told of with no `RAW_CALLS` row (`os.mu`)",
            "os.mu: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a pass-through through a helper and a binding (`os.nu`), reaching `knock`",
            "os.nu: missing its `SimWorld` answer (its pass-through reaches `Kernel::knock`, which `SimKernel` neither writes nor admits)",
        ),
        (
            "a forwarder destructuring `self` (`os.pi`: `let Self { inner, .. } = self`)",
            "os.pi: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a forwarder through a free function (`os.rho`: `host_rho(self)` reads `os.inner`)",
            "os.rho: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a forwarder through a helper trait's default method (`os.sigma`)",
            "os.sigma: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a forwarder through a local bound to `self` (`os.tau`: `let me = self; me.host()`)",
            "os.tau: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a forwarder through `(*self)` (`os.phi`: `(*self).host()`)",
            "os.phi: missing its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row",
        ),
        (
            "a call of a part that is the host's whole, reaching `knock` (`random.stigma`)",
            "random.stigma: missing its `SimWorld` answer (its pass-through reaches `Kernel::knock`, which `SimKernel` neither writes nor admits)",
        ),
        (
            "a door whose only listed case waits on a clock that does not move (`os.digamma`)",
            "os.digamma: missing a conformance case",
        ),
        ("a door whose only listed case forks (`os.koppa`)", "os.koppa: missing a conformance case"),
        ("a door whose only listed case takes a probe from its caller (`os.san`)", "os.san: missing a conformance case"),
        (
            "a `Resources:` line naming no method of a resource (`mapping.nonesuch`)",
            "a `Resources:` line names `mapping.nonesuch`, which is no method of the world or of a resource",
        ),
    ] {
        report(what, planted.problems.iter().any(|p| p.contains(needle)), String::new());
    }
    report(
        "a derived default is the trait's provided answer (`os.provided`)",
        planted.provided.iter().any(|p| p.starts_with("os.provided ")) && !planted.problems.iter().any(|p| p.starts_with("os.provided")),
        planted.provided.join(" | "),
    );
    report(
        "a hardware-gated case is specified, not yet validated, never covered",
        planted.unvalidated.iter().any(|(d, _)| d == "os.delta") && !planted.covered.contains(&"os.delta".to_owned()),
        String::new(),
    );
    for (what, door) in [
        ("a door with its own answer and a case is covered (`os.alpha`)", "os.alpha"),
        ("a pass-through whose kernel calls are `SimKernel`'s is covered (`os.kappa`)", "os.kappa"),
        ("the same through a binding is covered (`os.xi`)", "os.xi"),
        ("a call on another value named like a forwarder is no forward (`os.upsilon`)", "os.upsilon"),
        ("a pass-through reaching a real call `SimKernel` admits is covered (`os.chi`, `wave`)", "os.chi"),
        ("a forward of a method no kernel is told of is no bypass (`os.psi`)", "os.psi"),
        ("a call of a part that is the host's whole, over `SimKernel`'s own methods, is covered (`random.theta`)", "random.theta"),
        ("a door a listed case of the suite needs is covered (`os.omega`)", "os.omega"),
        ("a listed case covers its calls while the declaration serves them all (`os.sampi`)", "os.sampi"),
        ("a listed case covers a call it makes without requiring it (`os.heta`)", "os.heta"),
    ] {
        report(what, planted.covered.contains(&door.to_owned()), String::new());
    }
    report(
        "the resources' methods no `Resources:` line names are counted (`mapping.len`, `world.cached`)",
        planted.resources == 3 && planted.resources_unnamed == ["mapping.len", "world.cached"] && !planted.problems.iter().any(|p| p.contains("mapping.zero")),
        planted.resources_unnamed.join(" | "),
    );
    report("the admitted real call is reported (`wave`)", planted.admitted.contains("wave"), String::new());
    report(
        "an absent part the declaration names fails no door of it (`net`)",
        planted.absent.iter().any(|(part, _, doors)| part == "net" && *doors == 2) && !planted.problems.iter().any(|p| p.contains("net")),
        String::new(),
    );
    let elsewhere = doors::check(&plants, &planted_doors("elsewhere.rs", "served.yaml"), &contract)?;
    for (what, needle) in [
        ("a part whose type is neither the world's own, the host's nor a stand-in (`random`)", "the world's `Random` is `Dice`"),
        ("a door of that part misses its answer (`random.theta`)", "random.theta: missing its `SimWorld` answer"),
    ] {
        report(what, elsewhere.problems.iter().any(|p| p.contains(needle)), String::new());
    }
    let named = doors::check(&plants, &planted_doors("hosted.rs", "served_named.yaml"), &contract)?;
    report(
        "a door declared unserved and left to `Unsupported` does not fail (`os.eta`)",
        !named.problems.iter().any(|p| p.starts_with("os.eta")) && named.unserved.iter().any(|(_, doors)| doors.contains(&"os.eta".to_owned())),
        String::new(),
    );
    report(
        "a refusal declared unserved does not fail (`os.lambda`)",
        !named.problems.iter().any(|p| p.starts_with("os.lambda")),
        String::new(),
    );
    report(
        "a door declared uncovered does not fail for its case (`os.epsilon`)",
        !named.problems.iter().any(|p| p.starts_with("os.epsilon")) && named.uncovered.iter().any(|(_, doors)| doors.contains(&"os.epsilon".to_owned())),
        String::new(),
    );
    for (what, needle) in [
        ("a door declared unserved that is answered is stale (`os.alpha`)", "os.alpha: declared unserved, but answered"),
        ("a door declared uncovered that has a case is stale (`os.beta`)", "os.beta: declared uncovered, but a case names it"),
        ("a declaration naming no door (`os.nonesuch`)", "`unserved:` names `os.nonesuch`, which is no door"),
        ("a declaration naming a door of an absent part (`net.two`)", "`unserved:` names `net.two`, a door of an absent part"),
        ("a stand-in the declaration does not name (`net`)", "net: the world names the contract's stand-in for it"),
        ("a listed case that needs a call declared unserved covers nothing (`os.sampi`)", "os.sampi: missing a conformance case"),
        (
            "a suite case named for uncovered calls that is no case (`suite_nonesuch`)",
            "`uncovered:` names `suite_nonesuch`, which is no case of the contract's suite",
        ),
        (
            "a suite case named for uncovered calls that waits on the clock (`suite_waits`)",
            "`uncovered:` names the suite's case `suite_waits`, which is not run on this world",
        ),
        (
            "a suite case named for uncovered calls that needs an unserved call (`suite_needs_eta`)",
            "`uncovered:` names the suite's case `suite_needs_eta`, which is not run on this world",
        ),
    ] {
        report(what, named.problems.iter().any(|p| p.contains(needle)), String::new());
    }
    report(
        "a suite case named for uncovered calls that runs here is no problem (`suite_plain`)",
        !named.problems.iter().any(|p| p.contains("suite_plain")),
        String::new(),
    );

    println!("world-lint --plants: 6. the calls the list must deny");
    let without: String = shipped.lines().filter(|l| !l.contains("\"rustix::fs::open\"")).map(|l| format!("{l}\n")).collect();
    let found = super::undenied(&inputs.must_deny, &without);
    report(
        "a list without `rustix::fs::open`, which libraries call",
        found.len() == 1 && found[0].contains("`rustix::fs::open`"),
        found.join(" | "),
    );

    if let Some(cfg) = &inputs.lane.run_process {
        // The run process's list: a kernel call planted in a copy of one of its files is named,
        // and the files as they are pass.
        let copy = work.join("run_process");
        copy_dir(&root.join(&cfg.dir), &copy)?;
        let trap = copy.join("trap.rs");
        let text = fs::read_to_string(&trap).map_err(Error::io(&trap))?;
        write(&trap, &format!("/// Planted.\npub fn planted_pid() -> i32 {{\n    unsafe {{ libc::getpid() }}\n}}\n{text}"))?;
        let planted = super::run_calls::RunProcess { dir: copy, ..cfg.clone() };
        let found = super::run_calls::problems(root, &planted)?;
        report(
            "a kernel call planted in the run process (`libc::getpid` in `trap.rs`)",
            found.len() == 1 && found[0].contains("libc::getpid"),
            found.join(" | "),
        );
        let as_is = super::run_calls::problems(root, cfg)?;
        report("the run process's files as they are match the list", as_is.is_empty(), as_is.join(" | "));
    }

    if missed.is_empty() {
        println!("world-lint --plants: every plant caught");
        Ok(())
    } else {
        println!("world-lint --plants: {} missed: {}", missed.len(), missed.join("; "));
        Err(Error::WorldLintFailed(missed.len()))
    }
}

/// The source scan's plants: what, the module it sits in, the source, and the finding it must
/// produce (`None`: it must produce none).
const SCAN_PLANTS: &[(&str, &[&str], &str, Option<&str>)] = &[
    (
        "an `extern` block declaring libc's `open`",
        &["ffi"],
        "unsafe extern \"C\" { fn open(p: *const u8, f: i32) -> i32; }",
        Some("declares the C library's `open`"),
    ),
    (
        "a `#[link_name]` naming libc's `getpid`",
        &["ffi"],
        "unsafe extern \"C\" { #[link_name = \"getpid\"] fn my_pid() -> i32; }",
        Some("declares the C library's `getpid` (as `my_pid`"),
    ),
    (
        "an `extern` block outside `ffi`",
        &["book"],
        "unsafe extern \"C\" { fn price(x: f64) -> f64; }",
        Some("outside the crate's `ffi` module"),
    ),
    (
        "a `#[link]` outside `ffi`",
        &["nic"],
        "#[link(name = \"ibverbs\")] unsafe extern \"C\" { fn ibv_open_device(); }",
        Some("a `#[link]` outside"),
    ),
    (
        "an `asm!` system call",
        &[],
        "fn f() { unsafe { core::arch::asm!(\"syscall\", options(nostack)) } }",
        Some("`asm!` with `syscall`"),
    ),
    (
        "a `global_asm!` system call",
        &[],
        "core::arch::global_asm!(\".globl raw\", \"raw:\", \"mov eax, 39\", \"syscall\", \"ret\");",
        Some("`global_asm!` with `syscall`"),
    ),
    (
        "an `asm!` cycle-counter read",
        &[],
        "fn f() { unsafe { core::arch::asm!(\"rdtsc\", out(\"eax\") _, out(\"edx\") _) } }",
        Some("`asm!` with `rdtsc`"),
    ),
    ("an aarch64 `svc`", &[], "fn f() { unsafe { core::arch::asm!(\"svc 0\") } }", Some("`asm!` with `svc`")),
    ("non-device C code in `ffi` passes", &["ffi"], "unsafe extern \"C\" { fn price_c(x: f64) -> f64; }", None),
    (
        "a `cfg(test)` module is not production",
        &[],
        "#[cfg(test)] mod tests { fn f() { unsafe { core::arch::asm!(\"syscall\") } } }",
        None,
    ),
    (
        "a provider's `static AtomicBool`",
        &["sim"],
        "pub static FLAG: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);",
        Some("state outside the world"),
    ),
    (
        "a provider's `OnceLock<Arc<Engine>>`",
        &["sim"],
        "static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new(); fn f(e: &E) { let _ = ENGINE.set(e.engine()); }",
        Some("holds the world's engine"),
    ),
    (
        "a provider's `thread_local!` holding an engine",
        &["sim"],
        "thread_local! { static E: RefCell<Option<Arc<Engine>>> = const { RefCell::new(None) }; }",
        Some("a `thread_local!` in a provider's simulated library"),
    ),
    (
        "a provider's `OnceLock<&'static T>` stash",
        &["sim"],
        "static STASH: OnceLock<&'static Book> = OnceLock::new();",
        Some("stashes a `&'static` reference"),
    ),
    (
        "a `get_or_init` on the state cell",
        &["sim"],
        "static CELL: OnceLock<State> = OnceLock::new(); fn f() { let _ = CELL.get_or_init(State::default); }",
        Some("`CELL.get_or_init(..)`"),
    ),
    (
        "a provider's state key and code word pass",
        &["sim"],
        "static KEY: OnceLock<State> = OnceLock::new(); fn f(e: &E) { let _ = e.state(&KEY, State::default); } thread_local! { static CODE: Cell<c_int> = const { Cell::new(0) }; }",
        None,
    ),
];

/// The planted world's layout (`plants/doors/`), with the file under `world/` that holds its
/// `impl World` and the declaration it is held to.
fn planted_doors(world: &str, served: &str) -> DoorsConfig {
    DoorsConfig {
        sim_src: "doors".into(),
        world: Path::new("world").join(world),
        kernel: vec!["sim/kernel.rs".into()],
        served: Path::new("doors").join(served),
        cases: vec!["doors/cases".into()],
        parts: vec![Part {
            part: "os".into(),
            sim: vec!["sim".into()],
        }],
    }
}

/// Copies a plant workspace or crate, with its committed `Cargo.lock`, under the target
/// directory, replacing any earlier copy: a lockfile cargo wrote into a copy on an earlier run
/// would otherwise decide what this run resolves.
fn copy_plant(from: &Path, to: &Path) -> Result<PathBuf, Error> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(Error::io(to))?;
    }
    copy_dir(from, to)?;
    Ok(to.to_path_buf())
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(Error::io(dir))?;
    }
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    fs::write(path, text).map_err(Error::io(path))
}
