//! The frames the cases send: numbered, and filled so that a wrong byte shows.

/// An Ethernet type no protocol of the kernel's listens to.
const KIND: [u8; 2] = [0x88, 0xb5];
/// The address the far end sends from: one nobody makes cards with.
const FAR: [u8; 6] = [0x02, 0, 0, 0, 0, 0x0f];
/// Everybody's address.
pub(crate) const EVERYBODY: [u8; 6] = [0xff; 6];
/// The header and the number.
const FIXED: usize = 18;

/// A frame of `len` bytes to `to`, with its number after the header.
pub(crate) fn frame(to: [u8; 6], number: u32, len: usize) -> Vec<u8> {
    let mut frame = Vec::with_capacity(len.max(FIXED));
    for part in [&to[..], &FAR, &KIND, &number.to_be_bytes()] {
        frame.extend_from_slice(part);
    }
    frame.extend((FIXED..len).map(|i| fill(number, i)));
    frame
}

/// Byte `i` of frame `number`.
const fn fill(number: u32, i: usize) -> u8 {
    i.to_le_bytes()[0].wrapping_mul(7).wrapping_add(number.to_le_bytes()[0])
}

/// The number of a frame of the suite's; `None` for another's.
pub(crate) fn number(frame: &[u8]) -> Option<u32> {
    if frame.get(12..14)? != KIND {
        return None;
    }
    Some(u32::from_be_bytes(frame.get(14..FIXED)?.try_into().ok()?))
}

/// Where the first wrong byte of a frame sent with `sent` bytes is: behind those a cable pads
/// with zeros.
pub(crate) fn first_wrong(frame: &[u8], sent: usize) -> Option<usize> {
    let number = number(frame)?;
    let right = |i: usize| if i < sent { fill(number, i) } else { 0 };
    (FIXED..frame.len()).find(|i| frame[*i] != right(*i))
}

#[cfg(test)]
mod tests {
    use super::{EVERYBODY, first_wrong, frame, number};

    #[test]
    fn a_wrong_byte_shows_and_padding_is_zeros() {
        let mut one = frame(EVERYBODY, 9, 40);
        assert_eq!((one.len(), number(&one), first_wrong(&one, 40)), (40, Some(9), None));
        one.resize(60, 0);
        assert_eq!(first_wrong(&one, 40), None);
        one[30] ^= 1;
        assert_eq!(first_wrong(&one, 40), Some(30));
    }
}
