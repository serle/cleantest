//! A GPU entry's own keys: its render node and UUID (projected by the machine), and the knobs
//! of what its memory shows whom (the visibility log, `crate::device`).
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - gpu:
//!           model: L4
//!           render_node: render-a
//!           card_writes: { visible_to_kernels: after_flush, late_during_flush: true }
//!           pcie_reorder: { relaxed: 0.02, device: 0.01, window: 4 }
//!           wc: { hold: until_fence }
//!           unacquired_reads: poison
//!           bar1: 8GiB
//!           host_native_atomics: false
//! ```
//!
//! A knob not given takes the world's setting: adversarial where stage code is tested, measured
//! in a family's conformance suite.

use std::{format, vec::Vec};

use cleantest_machine::DeviceKind;

use super::{
    DeviceDecl, HostDecl,
    convert::{HostDeclError, count, value},
};
use crate::{
    device::{CardWrites, Gpu, Rules},
    machine_seed,
};

impl HostDecl {
    /// Each GPU's UUID and its rules, its knobs laid over `default`.
    ///
    /// # Errors
    ///
    /// A knob on a device that is no GPU, or a value out of its range.
    pub(crate) fn gpus(&self, default: Rules) -> Result<Vec<Gpu>, HostDeclError> {
        let mut out = Vec::new();
        let machine = self.machine()?;
        let specs = &machine.spec().devices;
        for (i, d) in self.devices.iter().flatten().enumerate() {
            for (kind, e) in d {
                let key = format!("devices[{i}].{kind}");
                if specs.get(i).is_none_or(|s| s.kind != DeviceKind::Gpu) {
                    refuse_gpu_keys(&key, e)?;
                    continue;
                }
                let bar1 = match &e.bar1 {
                    Some(b) => count(b, &format!("{key}.bar1"))?,
                    None => Gpu::BAR1,
                };
                out.push(Gpu {
                    uuid: specs[i].gpu_uuid(),
                    rules: rules(&key, e, default)?,
                    bar1,
                    native_atomics: e.host_native_atomics.unwrap_or(false),
                });
            }
        }
        Ok(out)
    }

    /// Gives each GPU that declares no UUID one of machine `name`, one of several: two machines
    /// have GPUs in the same slots, and no two real GPUs share a UUID.
    ///
    /// # Errors
    ///
    /// As [`machine`](Self::machine).
    pub(crate) fn fill_gpus(&mut self, name: &str) -> Result<(), HostDeclError> {
        let machine = self.machine()?;
        let id = machine_seed(0, name);
        for (entry, spec) in self.devices.iter_mut().flatten().zip(&machine.spec().devices) {
            for gpu in entry.values_mut().filter(|d| d.uuid.is_none() && spec.kind == DeviceKind::Gpu) {
                // The slot is the last group, as on a machine alone.
                let alone = spec.gpu_uuid();
                let slot = alone.rsplit('-').next().unwrap_or_default();
                gpu.uuid = Some(format!("GPU-{:08x}-{:04x}-{:04x}-0000-{slot}", id >> 32, id >> 16 & 0xffff, id & 0xffff));
            }
        }
        Ok(())
    }
}

fn refuse_gpu_keys(key: &str, e: &DeviceDecl) -> Result<(), HostDeclError> {
    let given = [
        ("render_node", e.render_node.is_some()),
        ("uuid", e.uuid.is_some()),
        ("card_writes", e.card_writes.is_some()),
        ("pcie_reorder", e.pcie_reorder.is_some()),
        ("wc", e.wc.is_some()),
        ("unacquired_reads", e.unacquired_reads.is_some()),
        ("bar1", e.bar1.is_some()),
        ("host_native_atomics", e.host_native_atomics.is_some()),
    ];
    match given.iter().find(|g| g.1) {
        Some((k, _)) => Err(value(format!("{key}.{k}"), "a GPU's key, on a device that is no GPU")),
        None => Ok(()),
    }
}

fn rules(key: &str, e: &DeviceDecl, mut r: Rules) -> Result<Rules, HostDeclError> {
    if let Some(c) = &e.card_writes {
        if let Some(v) = &c.visible_to_kernels {
            r.card_writes = match v.as_str() {
                "after_flush" => CardWrites::AfterFlush,
                "at_completion" => CardWrites::AtCompletion,
                other => return Err(value(format!("{key}.card_writes.visible_to_kernels"), format!("`{other}` is not after_flush or at_completion"))),
            };
        }
        if let Some(late) = c.late_during_flush {
            r.late_during_flush = late;
        }
    }
    if let Some(p) = &e.pcie_reorder {
        let share = |v: Option<f64>, k: &str, now: u32| match v {
            None => Ok(now),
            Some(x) if (0.0..=1.0).contains(&x) => Ok(ppm(x)),
            Some(x) => Err(value(format!("{key}.pcie_reorder.{k}"), format!("{x} is not a share between 0 and 1"))),
        };
        r.relaxed_ppm = share(p.relaxed, "relaxed", r.relaxed_ppm)?;
        r.device_ppm = share(p.device, "device", r.device_ppm)?;
        if let Some(w) = p.window {
            r.window = w;
        }
    }
    if let Some(w) = &e.wc {
        r.wc_hold = match w.hold.as_str() {
            "until_fence" => true,
            "flush_each_store" => false,
            other => return Err(value(format!("{key}.wc.hold"), format!("`{other}` is not until_fence or flush_each_store"))),
        };
    }
    if let Some(u) = &e.unacquired_reads {
        r.unacquired_poison = match u.as_str() {
            "poison" => true,
            "pass" => false,
            other => return Err(value(format!("{key}.unacquired_reads"), format!("`{other}` is not poison or pass"))),
        };
    }
    Ok(r)
}

/// A share in `[0, 1]` as parts per million.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "the share is checked to lie in [0, 1]")]
fn ppm(share: f64) -> u32 {
    (share * 1_000_000.0).round() as u32
}
