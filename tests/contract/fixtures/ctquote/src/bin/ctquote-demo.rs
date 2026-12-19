//! A production consumer of libctquote: loads the library this crate built through `Host`'s
//! loader, posts two SPX strikes and prints a mid price. Built without `sim`, it links no fake
//! (lane `zerocost` reads its symbols).

use std::io::{self, Write as _};

use ctquote::{BUILT_LIBRARY, Quotes};
use worldports_host::Host;

/// SPX strikes and prices, in cents.
const STRIKE_4800: i64 = 480_000;
const STRIKE_4850: i64 = 485_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: `BUILT_LIBRARY` is the libctquote this crate's build made.
    let q = unsafe { Quotes::load_from(&Host, BUILT_LIBRARY) }?;
    let mut book = q.book(c"SPX")?;
    book.post(STRIKE_4800, 1_240, 1_260)?;
    book.post(STRIKE_4850, 910, 930)?;
    let mid = book.mid(STRIKE_4800)?.ok_or("no quote for 4800")?;
    writeln!(io::stdout().lock(), "libctquote {}: SPX 4800 mid {}.{:02}", q.version(), mid / 100, mid % 100)?;
    Ok(())
}
