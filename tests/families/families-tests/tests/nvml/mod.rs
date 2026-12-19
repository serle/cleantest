//! The NVML conformance cases on the simulated library, and on the real one under `test_hw`; and
//! what the suite does not reach: the world's BAR1 account, the fault, and misuse.

mod processes;
#[cfg(feature = "test_hw")]
mod real;
mod window;

use cleantest_conformance::CaseEnd;
use cleantest_contract::SimWorld;
use cleantest_sim_nvml::conformance::{Rig, Suite, simulated};
use devlib_nvml::{Bar1, CallError, Session, abi::nvmlReturn_t};

use crate::support::world_from;

const UUID: &str = "GPU-4f3a91c2-7b60-4d5e-9a18-0c6d2e5fb713";
const BYTES: [u8; 16] = 0x4f3a_91c2_7b60_4d5e_9a18_0c6d_2e5f_b713_u128.to_be_bytes();

#[devlib::table(library = devlib_nvml::Nvml)]
struct Lib {
    nvmlInit_v2: _,
    nvmlShutdown: _,
    nvmlDeviceGetHandleByUUID: _,
    nvmlDeviceGetBAR1MemoryInfo: _,
}

/// One GPU with the entry's further `keys`, beside one of another maker's, and the library.
fn world(keys: &str, faults: &str, name: &str) -> SimWorld {
    world_from(
        &format!(
            "{{ host: {{ devices: [ {{ gpu: {{ name: gpu0, driver: nvidia, pci: '0000:f1:00.0', uuid: {UUID}, {keys} }} }}, \
               {{ gpu: {{ name: gpu1, driver: amdgpu, pci: '0000:41:00.0' }} }} ] }}, \
               libraries: {{ libnvidia-ml.so.1: {{}} }}, faults: {{ {faults} }} }}"
        ),
        name,
    )
}

/// Asks for BAR1 `times` times, as a program does.
fn asked(w: &SimWorld, times: usize) -> Vec<Result<Bar1, CallError>> {
    let lib = Lib::resolve(w).expect("the library binds");
    let session = Session::start(&lib).expect("it starts");
    let device = session.device(&lib, BYTES).expect("the GPU");
    (0..times).map(|_| device.bar1(&lib)).collect()
}

#[test]
fn the_simulated_library_passes_the_suite() {
    for (keys, bar1) in [("bar1: 8GiB", 8_u64 << 30), ("bar1: 256MiB, others_bar1: 4096", 256 << 20)] {
        let w = world(keys, "", "nvml-suite");
        let rig = Rig::from_yaml(&format!("{{ uuid: {UUID}, bar1: {bar1} }}")).expect("a rig");
        let report = Suite::new(rig).run(&simulated(&w));
        println!("{report}");
        assert!(report.cases().iter().all(|c| c.end == CaseEnd::Passed), "{report}");
        assert_eq!(report.cases().len(), 10);
    }
}

/// What another library of the GPU maps of BAR1 is gone from what NVML answers, till it is let go.
#[test]
fn what_is_mapped_through_another_library_is_not_free() {
    let w = world("bar1: 256MiB, others_bar1: 1048576", "", "nvml-account");
    let free = |w: &SimWorld| asked(w, 1)[0].expect("an answer").free;
    assert_eq!(free(&w), 255 << 20);
    let mapped = w.memories().charge_bar1(UUID, 5 << 20).expect("it fits");
    assert_eq!(free(&w), 250 << 20);
    drop(mapped);
    assert_eq!(free(&w), 255 << 20);
}

#[test]
fn a_gpu_lost_by_a_fault_answers_nothing_more() {
    // The lookup is the first question.
    let w = world("", "gpu0.nvml: { nth: 3, lost: true }", "nvml-lost");
    let codes: Vec<_> = asked(&w, 4).iter().map(|a| a.map_or_else(|e| e.code(), |_| nvmlReturn_t::SUCCESS)).collect();
    let (ok, lost) = (nvmlReturn_t::SUCCESS, nvmlReturn_t::GPU_IS_LOST);
    assert_eq!(codes, [ok, lost, lost, lost]);
}

#[devlib::table(library = devlib_cuda::Cuda, requires("gpu" = devlib::Version::number(12000)))]
struct Cuda {
    cuInit: _,
    cuDeviceGet: _,
    cuDeviceGetUuid_v2: _,
}

/// One entry is a card of both libraries: the UUID that CUDA answers is the one NVML knows it by.
#[test]
fn the_gpu_that_cuda_drives_is_found_by_the_uuid_cuda_gives() {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ gpu: {{ name: gpu0, driver: nvidia, uuid: {UUID}, memory: 1073741824, others_bar1: 4096 }} }} ] }}, \
           libraries: {{ libcuda.so.1: {{}}, libnvidia-ml.so.1: {{}} }} }}"
    );
    let w = world_from(&yaml, "nvml-and-cuda");
    let cuda = Cuda::resolve(&w).expect("CUDA binds");
    let (mut device, mut uuid) = (devlib_cuda::abi::CUdevice::default(), devlib_cuda::abi::CUuuid::default());
    // SAFETY: it takes no pointer.
    let started = unsafe { cuda.cuInit(0) };
    // SAFETY: a place for the device.
    let got = unsafe { cuda.cuDeviceGet(&raw mut device, 0) };
    // SAFETY: a place for the UUID, and the device just answered.
    let named = unsafe { cuda.cuDeviceGetUuid_v2(&raw mut uuid, device) };
    assert_eq!([started, got, named], [devlib_cuda::abi::CUresult::SUCCESS; 3]);
    let lib = Lib::resolve(&w).expect("NVML binds");
    let session = Session::start(&lib).expect("it starts");
    let bar1 = session.device(&lib, uuid.bytes.map(i8::cast_unsigned)).expect("the same GPU").bar1(&lib);
    assert_eq!(
        bar1,
        Ok(Bar1 {
            total: 8 << 30,
            free: (8 << 30) - 4096
        })
    );
}

#[test]
fn another_makers_gpu_is_not_nvmls() {
    let w = world("", "", "nvml-others");
    let lib = Lib::resolve(&w).expect("the library binds");
    let session = Session::start(&lib).expect("it starts");
    let other = w.memories().gpus()[1].trim_start_matches("GPU-").replace('-', "");
    let uuid = u128::from_str_radix(&other, 16).expect("a UUID").to_be_bytes();
    let refused = session.device(&lib, uuid).expect_err("no NVIDIA GPU");
    assert_eq!(refused.code(), nvmlReturn_t::NOT_FOUND);
}

#[test]
fn a_device_of_an_earlier_start_fails_the_test() {
    let w = world("", "", "nvml-stale");
    let lib = Lib::resolve(&w).expect("the library binds");
    let session = Session::start(&lib).expect("it starts");
    let stale = session.device(&lib, BYTES).expect("the GPU").as_raw();
    session.shutdown().expect("the last count");
    let _session = Session::start(&lib).expect("it starts again");
    let mut memory = devlib_nvml::abi::nvmlBAR1Memory_t::default();
    // SAFETY: (of the program) none: the device is an earlier start's, which the simulated library
    // tells by its address alone.
    let answer = unsafe { lib.nvmlDeviceGetBAR1MemoryInfo(stale, &raw mut memory) };
    assert_eq!(answer, nvmlReturn_t::INVALID_ARGUMENT);
    let said: Vec<String> = w.take_declined().iter().map(|d| format!("{d:?}")).collect();
    assert!(said.len() == 1 && said[0].contains("no device of libnvidia-ml since its last start"), "{said:?}");
}
