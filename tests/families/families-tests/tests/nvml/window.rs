//! Whether a table of SPX prices can be mapped for the processor to write straight into a GPU: the
//! check, and its tests on a simulated GPU.

use cleantest_contract::SimWorld;
use devlib_nvml::{CallError, Session};
use worldports::World;

use crate::support::world_from;

/// The functions the check calls, found in the library by name.
#[devlib::table(library = devlib_nvml::Nvml)]
struct Lib {
    nvmlInit_v2: _,
    nvmlShutdown: _,
    nvmlDeviceGetHandleByUUID: _,
    nvmlDeviceGetBAR1MemoryInfo: _,
}

/// Returns whether `bytes` more of the GPU's memory fit in the window the processor sees it by.
fn fits_in_window<W: World>(world: &W, uuid: [u8; 16], bytes: u64) -> Result<bool, CallError> {
    let lib = Lib::resolve(world).expect("the machine has NVIDIA's management library");
    let session = Session::start(&lib)?;
    let window = session.device(&lib, uuid)?.bar1(&lib)?;
    Ok(bytes <= window.free)
}

const UUID: [u8; 16] = 0x4f3a_91c2_7b60_4d5e_9a18_0c6d_2e5f_b713_u128.to_be_bytes();

const ONE_GPU: &str = "
host:
  devices:
    - gpu:
        name: gpu0
        driver: nvidia
        uuid: GPU-4f3a91c2-7b60-4d5e-9a18-0c6d2e5fb713
        bar1: 256MiB
        others_bar1: 1048576
libraries: { libnvidia-ml.so.1: {} }
";

fn one_gpu(faults: &str) -> SimWorld {
    world_from(&format!("{ONE_GPU}{faults}"), "nvml-window")
}

#[test]
fn a_table_fits_only_beside_what_others_have_mapped() {
    let w = one_gpu("");
    assert!(fits_in_window(&w, UUID, 255 << 20).expect("the GPU answers"));
    assert!(!fits_in_window(&w, UUID, 256 << 20).expect("the GPU answers"));
}

#[test]
fn a_lost_gpu_is_an_error_and_not_a_no() {
    let w = one_gpu("faults: { gpu0.nvml: { nth: 2, lost: true } }");
    let lost = fits_in_window(&w, UUID, 1 << 20).expect_err("the GPU is lost at the second call");
    assert_eq!(lost.to_string(), "nvml.nvmlDeviceGetBAR1MemoryInfo answered NVML_ERROR_GPU_IS_LOST");
}
