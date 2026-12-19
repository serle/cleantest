//! A suite's frame: what it asks the program `way` for, and its number.

/// The ways a frame asks for, as `programs.bpf.c` reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Ask {
    Abort = 0,
    Drop = 1,
    Pass = 2,
    SendBack = 3,
    SocketOrPass = 4,
    SocketOrDrop = 5,
}

pub(super) const KIND: [u8; 2] = [0x88, 0xb5];
pub(super) const ASK: usize = 14;
pub(super) const TOUCHED: usize = 15;
pub(super) const NUMBER: usize = 16;
pub(super) const END: usize = NUMBER + 8;

/// The shortest frame a card sends, without its checksum.
const LEN: usize = 60;

pub(super) fn frame(ask: Ask, number: u64) -> Vec<u8> {
    let mut f = vec![0; LEN];
    f[..6].fill(0xff);
    f[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0x01]);
    f[12..ASK].copy_from_slice(&KIND);
    f[ASK] = ask as u8;
    f[NUMBER..END].copy_from_slice(&number.to_ne_bytes());
    f
}

/// A frame's number and how often a program touched it.
pub(super) fn read(frame: &[u8]) -> Option<(u64, u8)> {
    let number = frame.get(NUMBER..END)?.first_chunk()?;
    (frame[12..ASK] == KIND).then(|| (u64::from_ne_bytes(*number), frame[TOUCHED]))
}
