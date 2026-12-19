//! The zero-cost lane's own checks: marks removed, and binaries compared without addresses.

use super::{
    binary::{init_array, normalised},
    strip::{unlabelled, unmarked},
};

#[test]
fn every_mark_is_removed_and_nothing_else() {
    let src = "#[sut(states = [Raw, Calibrated], kinds(K = [A, #[cfg(x)] B]))]\npub struct P<S>(S);\n#[sut(state)]\nimpl P<Raw> {\n    #[verb]\n    pub fn go(self) {}\n    #[sutx]\n    fn keep(&self) {}\n}\n";
    assert_eq!(unmarked(src), "pub struct P<S>(S);\nimpl P<Raw> {\n    pub fn go(self) {}\n    #[sutx]\n    fn keep(&self) {}\n}\n");
}

#[test]
fn instructions_lose_addresses_and_padding_but_keep_symbols() {
    let dump = "0000000000001000 <main>:\n    1000:\tlea    0x2f(%rip),%rax        # 2000 <x>\n    1007:\tcall   1100 <f+0x10>\n    100c:\tnop\n    100d:\tint3\n";
    let f = normalised(dump);
    assert_eq!(f["main"], ["lea RIP,%rax", "call <f+0x10>"]);
}

#[test]
fn every_site_label_becomes_its_part_and_nothing_else() {
    let src = "worldports::sites! { desk.save: fs.sync_all, desk.ready: point }\nHost.at(sites::SAVE).sync_all(&f)?;\nw.at(x).y();\n";
    assert_eq!(
        unlabelled(src),
        "worldports::sites! { desk.save: fs.sync_all, desk.ready: point }\nHost.fs().sync_all(&f)?;\nw.at(x).y();\n"
    );
}

#[test]
fn a_constructor_slot_reads_its_relocation_or_its_word() {
    let sections = "  [21] .init_array        INIT_ARRAY      0000000000004000 003000 000010 08  WA  0   0  8\n";
    let relocations = "0000000000004000  0000000000000008 R_X86_64_RELATIVE                    1b5a0\n";
    let mut image = vec![0_u8; 0x3010];
    image[0x3008..0x3010].copy_from_slice(&0x2_2000_u64.to_le_bytes());
    assert_eq!(init_array(sections, relocations, &image), [0x1_b5a0, 0x2_2000]);
    assert_eq!(init_array("", relocations, &image), Vec::<u64>::new());
}
