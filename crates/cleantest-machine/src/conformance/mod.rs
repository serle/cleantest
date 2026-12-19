//! Conformance: pure comparisons of a projection's text with the real kernel's text of the same
//! file, which the caller read. Format checks hold for any machine; value checks hold for a
//! machine captured from the same host.

#[cfg(test)]
pub(crate) mod tests;

use thiserror::Error;

use crate::{numa::CpuList, rlimits::Resource, thp::selected_mode};

/// The text shape a file's format check compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// `Key:  value kB` lines (`/proc/meminfo`, `node*/meminfo`).
    Meminfo,
    /// A cpulist line (`0-3,8-11`), possibly empty.
    Cpulist,
    /// A bracketed choice (`always [madvise] never`).
    Thp,
    /// `/proc/self/limits`' table.
    Limits,
    /// `Key:\tvalue` lines (`/proc/self/status`).
    Status,
    /// One unsigned integer.
    Number,
    /// One line of whitespace-separated integers (`distance`).
    Integers,
    /// A UUID (`boot_id`).
    Uuid,
    /// 32 hex digits (`/etc/machine-id`).
    MachineId,
    /// Any lines ending in a newline.
    Lines,
}

/// Returns the shape of the file at `path`.
#[must_use]
pub(crate) fn shape_of(path: &str) -> Shape {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "meminfo" => Shape::Meminfo,
        "cpulist" | "online" | "possible" | "isolated" | "present" | "has_memory" | "has_cpu" | "has_normal_memory" | "cpuset.cpus.effective" | "cpuset.mems.effective" => Shape::Cpulist,
        "enabled" | "defrag" | "shmem_enabled" => Shape::Thp,
        "limits" => Shape::Limits,
        "status" => Shape::Status,
        "distance" => Shape::Integers,
        "boot_id" => Shape::Uuid,
        "machine-id" => Shape::MachineId,
        _ if name.ends_with("_hugepages") || name.ends_with("_mempolicy") || matches!(name, "hpage_pmd_size" | "run" | "pages_sharing" | "pages_shared" | "io_uring_disabled") => Shape::Number,
        _ => Shape::Lines,
    }
}

/// A difference between a projection and the real file.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{path}{at}: {what}: model `{model}`, real `{real}`", at = at_line(*.line), model = .model.escape_debug(), real = .real.escape_debug())]
pub struct Mismatch {
    /// The file.
    pub path: String,
    /// The 1-based line, when one line differs.
    pub line: Option<usize>,
    /// What differs.
    pub what: &'static str,
    /// The model's text at the difference.
    pub model: String,
    /// The real text at the difference.
    pub real: String,
}

/// Returns `:<line>` when one line differs, else nothing.
fn at_line(line: Option<usize>) -> String {
    line.map(|l| format!(":{l}")).unwrap_or_default()
}

struct Ctx<'a> {
    path: &'a str,
}

impl Ctx<'_> {
    fn fail(&self, line: Option<usize>, what: &'static str, model: &str, real: &str) -> Mismatch {
        Mismatch {
            path: self.path.to_owned(),
            line,
            what,
            model: model.to_owned(),
            real: real.to_owned(),
        }
    }

    fn ensure(&self, ok: bool, line: Option<usize>, what: &'static str, model: &str, real: &str) -> Result<(), Mismatch> {
        if ok { Ok(()) } else { Err(self.fail(line, what, model, real)) }
    }
}

/// Compares the format of the model's text of `path` with the real kernel's.
///
/// It wants the same keys in the same order and the same column layout for meminfo, a parseable list for a cpulist, the
/// same choices with one bracketed for THP, the same header, rows and units for limits.
///
/// # Errors
///
/// [`Mismatch`] naming the first difference.
pub fn check(path: &str, model: &str, real: &str) -> Result<(), Mismatch> {
    let c = Ctx { path };
    c.ensure(model.ends_with('\n') == real.ends_with('\n'), None, "trailing newline", model, real)?;
    match shape_of(path) {
        Shape::Meminfo => check_meminfo(&c, model, real),
        Shape::Cpulist => {
            for (t, what) in [(model, "model text is not a cpulist"), (real, "real text is not a cpulist")] {
                c.ensure(t.ends_with('\n') && t.trim_end_matches('\n').parse::<CpuList>().is_ok(), None, what, model, real)?;
            }
            Ok(())
        }
        Shape::Thp => {
            let words = |t: &str| t.split_whitespace().map(|w| w.trim_matches(['[', ']']).to_owned()).collect::<Vec<_>>();
            c.ensure(words(model) == words(real), None, "THP choices", model, real)?;
            c.ensure(selected_mode(model).is_some() && selected_mode(real).is_some(), None, "one bracketed choice", model, real)
        }
        Shape::Limits => check_limits(&c, model, real),
        Shape::Status => check_status(&c, model, real),
        Shape::Number => c.ensure(model.trim_end().parse::<u64>().is_ok() && real.trim_end().parse::<u64>().is_ok(), None, "a number", model, real),
        Shape::Integers => {
            let ints = |t: &str| t.split_whitespace().map(|w| w.parse::<i64>().ok()).collect::<Option<Vec<_>>>().map(|v| v.len());
            c.ensure(ints(model).is_some() && ints(model) == ints(real), None, "integer count", model, real)
        }
        Shape::Uuid => {
            let uuid = |t: &str| {
                let groups: Vec<&str> = t.trim_end().split('-').collect();
                groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12]) && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()))
            };
            c.ensure(uuid(model) && uuid(real), None, "a UUID", model, real)
        }
        Shape::MachineId => {
            let id = |t: &str| t.trim_end().len() == 32 && t.trim_end().bytes().all(|b| b.is_ascii_hexdigit());
            c.ensure(id(model) && id(real), None, "32 hex digits", model, real)
        }
        Shape::Lines => Ok(()),
    }
}

/// Splits a meminfo line into its key (through the colon), the column after its value, the
/// value's digit count, and whether it ends in ` kB`.
fn meminfo_line(line: &str) -> Option<(&str, usize, usize, bool)> {
    let colon = line.find(':')?;
    let kb = line.ends_with(" kB");
    let body = line.strip_suffix(" kB").unwrap_or(line);
    let digits = body.len() - body.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    Some((&line[..=colon], body.len(), digits, kb))
}

fn check_meminfo(c: &Ctx<'_>, model: &str, real: &str) -> Result<(), Mismatch> {
    let (ml, rl): (Vec<&str>, Vec<&str>) = (model.lines().collect(), real.lines().collect());
    for (i, pair) in ml.iter().zip(&rl).enumerate() {
        let n = Some(i + 1);
        let (m, r) = (meminfo_line(pair.0), meminfo_line(pair.1));
        let ((mk, mend, md, mkb), (rk, rend, rd, rkb)) = m.zip(r).ok_or_else(|| c.fail(n, "a `Key: value` line", pair.0, pair.1))?;
        c.ensure(mk == rk, n, "key", pair.0, pair.1)?;
        c.ensure(mkb == rkb, n, "unit", pair.0, pair.1)?;
        c.ensure(md > 0 && rd > 0, n, "a value", pair.0, pair.1)?;
        // Equal digit counts must end in the same column; a wider number may push its own end.
        c.ensure(md != rd || mend == rend, n, "column layout", pair.0, pair.1)?;
    }
    c.ensure(ml.len() == rl.len(), None, "line count", &ml.len().to_string(), &rl.len().to_string())
}

fn check_limits(c: &Ctx<'_>, model: &str, real: &str) -> Result<(), Mismatch> {
    let (ml, rl): (Vec<&str>, Vec<&str>) = (model.lines().collect(), real.lines().collect());
    c.ensure(ml.len() == rl.len(), None, "row count", &ml.len().to_string(), &rl.len().to_string())?;
    for (i, (m, r)) in ml.iter().zip(&rl).enumerate() {
        let n = Some(i + 1);
        if i == 0 {
            c.ensure(m == r, n, "header", m, r)?;
            continue;
        }
        let col = |t: &'_ str, a: usize, b: usize| t.get(a..b.min(t.len())).unwrap_or("").trim().to_owned();
        c.ensure(col(m, 0, 26) == col(r, 0, 26), n, "row name", m, r)?;
        c.ensure(col(m, 68, 200) == col(r, 68, 200), n, "unit", m, r)?;
        for (a, b) in [(26, 47), (47, 68)] {
            let v = |t: &str| col(t, a, b) == "unlimited" || col(t, a, b).parse::<u64>().is_ok();
            c.ensure(v(m) && v(r), n, "a limit value", m, r)?;
        }
    }
    Ok(())
}

fn check_status(c: &Ctx<'_>, model: &str, real: &str) -> Result<(), Mismatch> {
    let keys = |t: &str| t.lines().filter_map(|l| l.split_once(":\t").map(|(k, _)| k.to_owned())).collect::<Vec<_>>();
    let (mk, rk) = (keys(model), keys(real));
    c.ensure(mk.len() == model.lines().count(), None, "every line `Key:\\tvalue`", model, "")?;
    let mut at = 0;
    for k in &mk {
        let pos = rk[at..].iter().position(|r| r == k).ok_or_else(|| c.fail(None, "a key the kernel shows, in its order", k, ""))?;
        at += pos + 1;
    }
    for line in model.lines().filter(|l| l.starts_with("Cap")) {
        let v = line.split_once(":\t").map_or("", |(_, v)| v);
        c.ensure(v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit()), None, "a 16-digit capability mask", line, "")?;
    }
    Ok(())
}

/// Compares the values a machine captured from this host reproduces.
///
/// They are the huge page counts (not `Rsvd`, a reservation other processes hold), THP modes, CPU and node lists, distances, the
/// kernel's identity, and the captured rows of `/proc/self/limits`. Other files pass.
///
/// # Errors
///
/// [`Mismatch`] naming the first value that differs.
pub fn check_values(path: &str, model: &str, real: &str) -> Result<(), Mismatch> {
    let c = Ctx { path };
    let name = path.rsplit('/').next().unwrap_or(path);
    match shape_of(path) {
        Shape::Meminfo => {
            let pick = |t: &str| {
                t.lines()
                    .filter(|l| {
                        ["MemTotal:", "HugePages_Total:", "HugePages_Free:", "HugePages_Surp:", "Hugepagesize:", "Hugetlb:"]
                            .iter()
                            .any(|k| l.trim_start_matches(|ch: char| ch != 'H' && ch != 'M').starts_with(k))
                    })
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                    .collect::<Vec<_>>()
            };
            let (m, r) = (pick(model), pick(real));
            for (a, b) in m.iter().zip(&r) {
                c.ensure(a == b, None, "value", a, b)?;
            }
            c.ensure(m.len() == r.len(), None, "huge page lines", &m.join("; "), &r.join("; "))
        }
        Shape::Cpulist => c.ensure(model.trim_end().parse::<CpuList>().ok() == real.trim_end().parse::<CpuList>().ok(), None, "CPUs", model, real),
        Shape::Thp => c.ensure(selected_mode(model) == selected_mode(real), None, "mode", model, real),
        Shape::Limits => {
            let rows = |t: &str| {
                t.lines()
                    .filter(|l| {
                        [Resource::Memlock, Resource::Rtprio, Resource::Nice, Resource::Stack, Resource::Nofile]
                            .iter()
                            .any(|r| l.starts_with(r.row().0))
                    })
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                    .collect::<Vec<_>>()
            };
            c.ensure(rows(model) == rows(real), None, "limits", &rows(model).join("; "), &rows(real).join("; "))
        }
        Shape::Number if name != "resv_hugepages" && name != "pages_sharing" && name != "pages_shared" => c.ensure(model.trim_end() == real.trim_end(), None, "value", model, real),
        Shape::Integers => c.ensure(model.split_whitespace().eq(real.split_whitespace()), None, "values", model, real),
        Shape::Lines if matches!(name, "osrelease" | "version_signature" | "cmdline") => c.ensure(model == real, None, "text", model, real),
        _ => Ok(()),
    }
}
