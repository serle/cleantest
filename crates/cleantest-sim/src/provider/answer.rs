//! `provider::answer`: the sequence of one simulated call, from the C function a program called
//! to the value it gets back.
//!
//! ```text
//!  answer::<Open>(handle).refused(|| ..).run(|e| ..)
//!
//!   1 the entry's library file            its row in a table of calls
//!   2 the call's world                    the announced call's; a library's own; else the one that fits
//!   3 the convention, made once           `Default`, or `convention_with`
//!   4 unannounced: count, fault, frame    a refusal runs `refused`, and the body does not run
//!   5 the body                            `Err(code)` and a panic become the convention's failed answer
//!   6 the journal, and the error word     written last
//! ```

use core::{any::Any, fmt, num::NonZeroI32};
use std::{
    borrow::ToOwned,
    boxed::Box,
    format,
    io::Write as _,
    panic::{AssertUnwindSafe, catch_unwind},
    process,
    string::String,
    thread,
};

use worldports::{CallEnd, Convention, LibraryCall, Stateless, TypedCall, Verdict};

use super::{
    Provider,
    frames::{self, WorldRef, marked},
    linked,
};

/// A convention `answer` can make by itself: one that holds no state.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the convention `{Self}` holds state, so `answer` cannot make it", label = "write `.convention_with(|e| ..)` before `.run(..)`")]
pub trait MadeByDefault: Default {}
impl<T: Stateless> MadeByDefault for T {}

/// The sequence of one simulated call, being built. `M` says how the entry's convention is made.
#[must_use = "an answer does nothing until `.run(..)` or `.run_plain(..)`"]
pub struct Answer<'a, C: LibraryCall, M = ByDefault> {
    handle: C::Handle,
    made: M,
    refused: Option<Box<dyn FnOnce() + 'a>>,
}

impl<C: LibraryCall, M> fmt::Debug for Answer<'_, C, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Answer({})", C::ENTRY)
    }
}

/// The convention is made by `Default`: the entry's holds no state.
#[derive(Debug)]
pub struct ByDefault(());

/// The convention is made by the function given to `convention_with`.
#[derive(Debug)]
pub struct With<F>(F);

/// Starts the answer of one call of entry `C` on `handle`: what a fake's C function does first.
/// `#[fake]` writes it.
pub fn answer<'a, C: LibraryCall>(handle: C::Handle) -> Answer<'a, C> {
    Answer {
        handle,
        made: ByDefault(()),
        refused: None,
    }
}

impl<'a, C: LibraryCall, M> Answer<'a, C, M> {
    /// What to write when the call is refused and its body does not run: an out-parameter a
    /// failed call still sets. It runs at most once.
    pub fn refused(mut self, write: impl FnOnce() + 'a) -> Self {
        self.refused = Some(Box::new(write));
        self
    }
}

const fn can_fail<C: LibraryCall>() {
    assert!(
        <C::Fails as Convention<C::Returned>>::CAN_FAIL,
        "this entry cannot fail, so its body has no `Err` to answer: write `.run_plain(|e| value)`"
    );
}

impl<'a, C: LibraryCall> Answer<'a, C, ByDefault> {
    /// Makes the entry's convention with `make`, once, before anything asks it: for a
    /// convention that holds state.
    pub fn convention_with<F: FnOnce(&Provider<'_>) -> C::Fails>(self, make: F) -> Answer<'a, C, With<F>> {
        Answer {
            handle: self.handle,
            made: With(make),
            refused: self.refused,
        }
    }
    /// Runs the call: `body` answers the value, or the code the call fails with.
    pub fn run(self, body: impl FnOnce(&Provider<'_>) -> Result<C::Returned, NonZeroI32>) -> C::Returned
    where
        C::Fails: MadeByDefault,
    {
        const { can_fail::<C>() }
        sequence::<C>(self.handle, self.refused, |_| C::Fails::default(), body)
    }
    /// Runs the call: the body's value is the answer, whatever it is.
    pub fn run_plain(self, body: impl FnOnce(&Provider<'_>) -> C::Returned) -> C::Returned
    where
        C::Fails: MadeByDefault,
    {
        sequence::<C>(self.handle, self.refused, |_| C::Fails::default(), |e| Ok(body(e)))
    }
}

impl<C: LibraryCall, F: FnOnce(&Provider<'_>) -> C::Fails> Answer<'_, C, With<F>> {
    /// Runs the call: `body` answers the value, or the code the call fails with.
    pub fn run(self, body: impl FnOnce(&Provider<'_>) -> Result<C::Returned, NonZeroI32>) -> C::Returned {
        const { can_fail::<C>() }
        sequence::<C>(self.handle, self.refused, self.made.0, body)
    }
    /// Runs the call: the body's value is the answer, whatever it is.
    pub fn run_plain(self, body: impl FnOnce(&Provider<'_>) -> C::Returned) -> C::Returned {
        sequence::<C>(self.handle, self.refused, self.made.0, |e| Ok(body(e)))
    }
}

fn panic_text(p: &(dyn Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no text".to_owned())
}

/// C has no way to carry on: the line is printed and the process ends.
pub(super) fn ends(why: &str) -> ! {
    // To the process's own standard error: the harness holds back what `eprintln!` prints, and
    // the process is about to end.
    let _ = writeln!(std::io::stderr().lock(), "cleantest: {why}");
    process::abort()
}

/// The library file of `entry`, from its row in a table of calls.
fn file_of(entry: &str) -> &'static str {
    match linked::call_row(entry).map(|(_, row)| row.file()) {
        Some(Some(file)) => file,
        Some(None) => ends(&format!(
            "`{entry}` is declared as the program's own code (`none:`), so it is in no library file and has no fake: declare it under the file whose function answers it"
        )),
        None => ends(&format!(
            "`{entry}` is in no table of calls, so nothing says which library file it is in: declare it with `library_calls!` in its catalogue; under Miri, list that table under `calls:` in the block"
        )),
    }
}

fn sequence<'a, C: LibraryCall>(
    handle: C::Handle,
    refused: Option<Box<dyn FnOnce() + 'a>>,
    make: impl FnOnce(&Provider<'_>) -> C::Fails,
    body: impl FnOnce(&Provider<'_>) -> Result<C::Returned, NonZeroI32>,
) -> C::Returned {
    let entry = C::ENTRY;
    // Announced: counting, faults and the journal were the world's in `enter_call`.
    let claimed = frames::claim(entry);
    let file = file_of(entry);
    let own = if claimed.is_some() { None } else { frames::own_of(entry, file) };
    let world: WorldRef = match claimed.as_ref().or(own.as_ref()) {
        Some(world) => WorldRef::clone(world),
        None => match frames::of_unannounced(file) {
            Ok(world) => world,
            Err(none) if none.is_empty() => ends(&format!("`{entry}` was called on thread {:?}, and no live world simulates `{file}`", thread::current().id())),
            Err(several) => {
                // Each world records the failure, and the call is declined in the first built.
                for w in &several {
                    let why = format!(
                        "`{entry}` was called with no announcement while {} worlds simulate `{file}`, and nothing says which it belongs to: open the library on the calling thread, or run one such world at a time",
                        several.len()
                    );
                    frames::fail(w, entry, why);
                }
                let first = &several[0];
                let fails = make(&Provider::new(first, file));
                write_refused::<C>(first, refused);
                return first_code::<C>(&fails);
            }
        },
    };
    if world.process.libraries.simulated(file).is_none() {
        ends(&format!(
            "`{entry}` was called on thread {:?} in a world that does not simulate `{file}`: its scenario does not declare the file, or declares it with another backend",
            thread::current().id()
        ));
    }
    let e = Provider::new(&world, file);
    // The convention is made once, after the world is found and before anything asks it.
    let fails =
        catch_unwind(AssertUnwindSafe(|| make(&e))).unwrap_or_else(|p| ends(&format!("`{entry}`: the function given to `convention_with` panicked, so the call has no answer: {}", panic_text(&*p))));
    let run = |fails: &C::Fails| -> C::Returned {
        match catch_unwind(AssertUnwindSafe(|| body(&e))) {
            Ok(Ok(answer)) => answer,
            Ok(Err(code)) => marked(|| fails.fail(code)),
            Err(p) => {
                frames::fail(&world, entry, format!("the fake of `{entry}` panicked: {}", panic_text(&*p)));
                first_code::<C>(fails)
            }
        }
    };
    if claimed.is_some() {
        return run(&fails);
    }
    // Reached inside another entry's call into this world's simulated library: the library's
    // own function, told to nobody.
    if own.is_some() {
        return frames::own(&world, entry, || run(&fails));
    }
    let detail = |_: &mut fmt::Formatter<'_>| Ok(());
    let call = TypedCall::of::<C>(handle, &detail);
    match frames::enter(&world, &call) {
        // The body does not run, so `refused` does.
        Verdict::Refuse(code) => {
            write_refused::<C>(&world, refused);
            marked(|| fails.fail(code))
        }
        verdict => {
            let _ = frames::claim(entry);
            let answer = run(&fails);
            frames::leave(&world, &call, CallEnd::returned::<C>(&fails, &answer));
            // The body ran: what it wrote stays, and `refused` is not run.
            if let Verdict::RunThenReport(code) = verdict {
                drop(answer);
                return marked(|| fails.fail(code));
            }
            answer
        }
    }
}

/// Runs `refused`, at most once and only where the body did not run. A panic in it is a
/// recorded failure, and the answer is still made.
fn write_refused<'a, C: LibraryCall>(world: &WorldRef, refused: Option<Box<dyn FnOnce() + 'a>>) {
    let Some(write) = refused else { return };
    if let Err(p) = catch_unwind(AssertUnwindSafe(write)) {
        frames::fail(world, C::ENTRY, format!("the `refused` of `{}` panicked: {}", C::ENTRY, panic_text(&*p)));
    }
}

/// The failed answer of a call no body answered: the first of its codes.
fn first_code<C: LibraryCall>(fails: &C::Fails) -> C::Returned {
    match C::CODES.first() {
        Some((_, code)) => marked(|| fails.fail(*code)),
        None => ends(&format!("`{}` lists no code, so it has no failed answer", C::ENTRY)),
    }
}
