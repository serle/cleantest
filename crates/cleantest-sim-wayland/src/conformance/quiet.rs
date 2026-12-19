//! The cases that open no window.

use core::time::Duration;

use cleantest_conformance::{Stop, SuiteReport};
use devlib_wayland::{Fourcc, ImageSpec, Modifier, Plane, Refusal, Seat, Size};
use worldports::{DmaBuf, MemfdFlags, prelude::*};

use super::{
    Case, Picture as _, Pictures,
    bench::{Bench, unmade},
    ensure, failed,
};

const SMALL: Size = Size { width: 320, height: 200 };

pub(super) fn run<W: World>(w: &W, pictures: &impl Pictures<W>, report: &mut SuiteReport) {
    report.record("wayland_globals", globals(w));
    report.record("wayland_formats", formats(w));
    report.record("wayland_image_is_taken", image(w, pictures));
    report.record("wayland_file_is_no_image", file(w));
    report.record("wayland_keymap", keymap(w));
    report.record("wayland_nothing_unasked", nothing(w));
    report.record("wayland_two_connections", two(w));
}

/// The globals a window needs are offered, and the times are on the program's own clock.
fn globals<W: World>(w: &W) -> Case {
    let bench = Bench::connect(w, Seat::None)?;
    let facts = bench.comp.facts();
    for needed in ["wl_compositor", "xdg_wm_base", "zwp_linux_dmabuf_v1", "wp_linux_drm_syncobj_manager_v1", "wp_presentation"] {
        let version = facts.globals.iter().find(|g| *g.interface == *needed).map(|g| g.version);
        ensure(version.is_some_and(|v| v > 0), || format!("{needed} is not offered"))?;
    }
    ensure(facts.clock == Some(1), || format!("the clock of its times is {:?}, not CLOCK_MONOTONIC", facts.clock))?;
    bench.close()
}

/// It takes images of the plain format, by modifiers, on a GPU this machine has.
fn formats<W: World>(w: &W) -> Case {
    let bench = Bench::connect(w, Seat::None)?;
    let formats = bench.comp.formats();
    ensure(formats.modifiers(Fourcc::XRGB8888).next().is_some(), || format!("no modifier of XR24 among {:?}", formats.pairs()))?;
    let mut pairs = formats.pairs().to_vec();
    let many = pairs.len();
    pairs.sort_unstable();
    pairs.dedup();
    ensure(pairs.len() == many, || "a pair is told twice".into())?;
    ensure(formats.device() != 0, || "no GPU is named".into())?;
    bench.close()
}

/// An image is taken, is free, and can be ended and made again.
fn image<W: World>(w: &W, pictures: &impl Pictures<W>) -> Case {
    let bench = Bench::connect(w, Seat::None)?;
    let picture = pictures.make(&bench.comp, SMALL)?;
    for _ in 0..2 {
        // SAFETY: the dma-buf holds an image of that spec; nothing is shown.
        let taken = unsafe { bench.comp.import_by(&picture.dma_buf(), picture.spec(), bench.soon()) };
        let image = taken.map_err(unmade("the import"))?.ok_or_else(|| failed("no answer to an import"))?;
        ensure(image.is_free(), || "an image that was never shown is not free".into())?;
        ensure(image.size() == SMALL, || format!("its size is {:?}", image.size()))?;
        image.destroy().map_err(|e| failed(format!("its end: {}", e.error())))?;
    }
    bench.close()
}

/// A file that is no dma-buf is refused, and the connection goes on.
fn file<W: World>(w: &W) -> Case {
    let bench = Bench::connect(w, Seat::None)?;
    let file = w.os().memfd_create(c"no dma-buf", MemfdFlags::CLOEXEC).map_err(|e| Stop::Environment(e.to_string()))?;
    w.fs().set_len(&file, 1 << 20).map_err(|e| Stop::Environment(e.to_string()))?;
    let modifiers: Vec<_> = bench.comp.formats().modifiers(Fourcc::XRGB8888).collect();
    let modifier = *modifiers.iter().find(|m| **m == Modifier::LINEAR).or(modifiers.first()).ok_or_else(|| failed("no modifier"))?;
    let spec = ImageSpec {
        size: SMALL,
        format: Fourcc::XRGB8888,
        modifier,
        planes: [Some(Plane { offset: 0, pitch: SMALL.width * 4 }), None, None, None],
    };
    // SAFETY: nothing is drawn and nothing shown; the compositor is to find that this is no image.
    let taken = unsafe { bench.comp.import_by(&DmaBuf::<_>::from_exported(file, 1 << 20), spec, bench.soon()) };
    match taken {
        Err(refusal) => match refusal.error() {
            Refusal::ImageRefused => {}
            other => return Err(failed(format!("it was answered {other}"))),
        },
        Ok(image) => return Err(failed(format!("a plain file was taken for an image: {}", image.is_some()))),
    }
    bench.close()
}

/// A connection that asked for the keyboard has its layout before any key.
fn keymap<W: World>(w: &W) -> Case {
    let mut bench = Bench::connect(w, Seat::KeyboardAndPointer)?;
    bench.listen(Duration::from_millis(200))?;
    let keymap = bench.comp.keymap().ok_or_else(|| Stop::Absent("a keyboard".into()))?;
    ensure(keymap.trim_start().starts_with("xkb_keymap"), || format!("the keymap starts {:?}", keymap.get(..40)))?;
    bench.close()
}

/// A program with no window is told of nothing.
fn nothing<W: World>(w: &W) -> Case {
    let mut bench = Bench::connect(w, Seat::KeyboardAndPointer)?;
    bench.listen(Duration::from_millis(300))?;
    ensure(bench.log.is_empty(), || format!("it was told {:?}", bench.log))?;
    bench.close()
}

/// A second connection is as good as the first, beside it and after it.
fn two<W: World>(w: &W) -> Case {
    let first = Bench::connect(w, Seat::None)?;
    let second = Bench::connect(w, Seat::None)?;
    let interfaces = |b: &Bench<'_, W>| b.comp.facts().globals.into_iter().map(|g| (g.interface, g.version)).collect::<Vec<_>>();
    ensure(interfaces(&first) == interfaces(&second), || "they were offered different things".into())?;
    first.close()?;
    second.close()
}
