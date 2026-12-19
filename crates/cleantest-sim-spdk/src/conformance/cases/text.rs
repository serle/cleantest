//! Addresses read from words. No env layer is asked.

use core::ffi::{CStr, c_char};

use cleantest_conformance::Stop;
use devlib_spdk::abi::{spdk_nvme_transport_id, spdk_nvme_transport_type as transport, spdk_nvmf_adrfam as family, spdk_pci_addr};
use worldports::World;

use crate::conformance::{bench::same, tables::Library};

/// An address in each form it is written in; a wrong one leaves what was there.
pub(super) fn pci_addresses<W: World>(spdk: &Library<W>) -> Result<(), Stop> {
    let read = |text: &CStr| {
        let mut addr = spdk_pci_addr { domain: 7, bus: 7, dev: 7, func: 7 };
        // SAFETY: a place for the address, and a C string.
        let code = unsafe { spdk.spdk_pci_addr_parse(&raw mut addr, text.as_ptr()) };
        (code, (addr.domain, addr.bus, addr.dev, addr.func))
    };
    for (text, wanted) in [
        (c"0001:5e:1f.7", (1, 0x5e, 0x1f, 7)),
        (c"0001.5e.1f.7", (1, 0x5e, 0x1f, 7)),
        (c"1:5e:02", (1, 0x5e, 2, 0)),
        (c"5e:02.1", (0, 0x5e, 2, 1)),
        (c"5e.02.1", (0, 0x5e, 2, 1)),
        (c"5e:02", (0, 0x5e, 2, 0)),
        (c"0x1:0x5e:0x2.0x1", (1, 0x5e, 2, 1)),
        (c" 0000:5e:00.1 and more", (0, 0x5e, 0, 1)),
    ] {
        same(&format!("{text:?}"), read(text), (0, wanted))?;
    }
    for wrong in [c"", c"nonsense", c"5e", c"0:100:0.0", c"0:0:20.0", c"0:0:0.8"] {
        same(&format!("{wrong:?}"), read(wrong), (-libc::EINVAL, (7, 7, 7, 7)))?;
    }
    Ok(())
}

fn text_of<const N: usize>(text: &[c_char; N]) -> String {
    text.iter().take_while(|c| **c != 0).map(|c| char::from(c.cast_unsigned())).collect()
}

/// A transport id in words: what each key writes, what is skipped and what is refused.
pub(super) fn transport_ids<W: World>(spdk: &Library<W>) -> Result<(), Stop> {
    let read = |text: &CStr| {
        let mut id = spdk_nvme_transport_id::default();
        // SAFETY: a place for the id, and a C string.
        let code = unsafe { spdk.spdk_nvme_transport_id_parse(&raw mut id, text.as_ptr()) };
        (code, id)
    };
    let (code, id) = read(c"trtype:rdma adrfam:ipv4 traddr:10.0.1.100 trsvcid:4420 subnqn:nqn.2016-06.io.spdk:cnode1 priority:3");
    same("an id in words", code, 0)?;
    same("its kinds", (id.trtype, id.adrfam, id.priority), (transport::RDMA, family::IPV4, 3))?;
    let texts = (text_of(&id.trstring), text_of(&id.traddr), text_of(&id.trsvcid), text_of(&id.subnqn));
    let wanted = ("RDMA", "10.0.1.100", "4420", "nqn.2016-06.io.spdk:cnode1");
    same("its texts", texts, (wanted.0.into(), wanted.1.into(), wanted.2.into(), wanted.3.into()))?;
    for (text, kind) in [
        (c"trtype:PCIe traddr:0000:41:00.0", transport::PCIE),
        (c"trtype=TCP", transport::TCP),
        (c"trtype:VfioUser", transport::VFIOUSER),
        (c"trtype:nope", transport::CUSTOM),
        (c"hostaddr:10.0.0.1 ns:1 colour:red trtype:FC", transport::FC),
    ] {
        let (code, id) = read(text);
        same(&format!("{text:?}"), (code, id.trtype), (0, kind))?;
    }
    same("a drive's address", text_of(&read(c"trtype:PCIe traddr:0000:41:00.0").1.traddr), "0000:41:00.0".into())?;
    for wrong in [c"trtype:RDMA bogus", c"trtype: RDMA", c"adrfam:nope", c"priority:12345", c"trtype:a-transport-of-more-than-thirty-two"] {
        same(&format!("{wrong:?}"), read(wrong).0, -libc::EINVAL)?;
    }
    // The words before a wrong one are written all the same.
    same("the word before a wrong one", read(c"trtype:TCP bogus").1.trtype, transport::TCP)
}
