use std::ffi::CStr;

use ctquote::Quotes;
use worldports_host::Host;
/// Loading libctquote from a caller-chosen file is `unsafe`: any other object's initialisers run,
/// and its symbols are called at libctquote's signatures. The soname alone is safe.
fn from_a_chosen_file(path: &CStr) {
    let _ = Quotes::load_from(&Host, path); //~ call to unsafe function
}
fn by_its_soname() {
    let _ = Quotes::load(&Host);
}

fn main() {
    from_a_chosen_file(c"/opt/other/libnot-ctquote.so");
    by_its_soname();
}
