//! What the suite does not reach: the faults a scenario arms on a GPU, and what a program that
//! breaks the specification's rules is told.

use core::{
    ptr::{null, null_mut},
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib_vulkan::{
    Extensions,
    abi::{
        ApiConstants, VkBuffer, VkBufferCopy, VkBufferMemoryBarrier2, VkBufferUsageFlags, VkCommandBuffer, VkCommandPoolCreateInfo, VkDependencyInfo, VkFenceCreateInfo, VkPipelineStageFlags2,
        VkResult, VkSemaphore, VkSemaphoreSignalInfo, VkSemaphoreType, VkSemaphoreWaitInfo,
    },
};
use worldports::prelude::*;

use super::{
    program::{OK, Program, card},
    world,
};

/// Runs `program` in four scheduled runs.
#[track_caller]
fn in_runs(faults: &str, name: &str, program: fn(&SimWorld)) {
    for seed in 1..=4 {
        let ran = world(faults, name).run_scheduled(&RunSettings::seeded(seed), move |w| program(&w));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

/// Three fills, one after the other; what each submission and the wait behind it answered.
fn three(w: &SimWorld) -> (Vec<(VkResult, VkResult)>, Duration) {
    let p = Program::new(w);
    let (buffer, _) = p.buffer();
    let began = w.clock().now();
    let answers = (0..3).map(|_| (p.submit(p.filling(buffer), None, None, null_mut()), p.idle())).collect();
    let took = w.clock().now().saturating_since(began);
    core::mem::forget(p);
    (answers, took)
}

const LOST: VkResult = VkResult::ERROR_DEVICE_LOST;

#[test]
fn a_fault_loses_the_device_at_the_submission_it_names() {
    in_runs("gpu0.submit: { nth: 2, lost: true }", "vulkan-lost", |w| {
        assert_eq!(three(w).0, [(OK, OK), (OK, LOST), (LOST, LOST)]);
    });
}

#[test]
fn a_queue_that_hangs_is_taken_away_after_a_while() {
    in_runs("gpu0.submit: { nth: 2, hang: true }", "vulkan-hang", |w| {
        let (answers, took) = three(w);
        assert_eq!(answers, [(OK, OK), (OK, LOST), (LOST, LOST)]);
        assert!(took >= Duration::from_secs(10), "{took:?}");
    });
}

#[test]
fn a_submission_that_is_delayed_ends_later_and_well() {
    in_runs("gpu0.submit: { nth: 2, delay: 40ms }", "vulkan-delay", |w| {
        let (answers, took) = three(w);
        assert_eq!(answers, [(OK, OK); 3]);
        assert!(took >= Duration::from_millis(40), "{took:?}");
    });
}

#[test]
fn an_allocation_finds_the_memory_taken() {
    in_runs("gpu0.allocate: { nth: 2, full: true }", "vulkan-full", |w| {
        let p = Program::new(w);
        let answers: Vec<VkResult> = (0..3).map(|_| p.memory(1 << 16, 1).0).collect();
        assert_eq!(answers, [OK, VkResult::ERROR_OUT_OF_DEVICE_MEMORY, OK]);
        core::mem::forget(p);
    });
}

/// The card's heap holds what it holds, and no more.
#[test]
fn the_cards_memory_runs_out_and_comes_back() {
    in_runs("", "vulkan-heap", |w| {
        let p = Program::new(w);
        let full = VkResult::ERROR_OUT_OF_DEVICE_MEMORY;
        let held: Vec<_> = (0..3).map(|_| p.memory(3 << 30, 1)).collect();
        assert_eq!(held.iter().map(|(code, _)| *code).collect::<Vec<_>>(), [OK, OK, full]);
        // SAFETY: the memory is live, and nothing uses it.
        unsafe { p.rows.vkFreeMemory(p.at(), held[0].1, null()) };
        assert_eq!(p.memory(3 << 30, 1).0, OK);
        core::mem::forget(p);
    });
}

/// A program that breaks one rule of the specification.
type Misuse = fn(&Program<SimWorld>);

/// Work that does not end before `semaphore` reaches 1.
fn held(p: &Program<SimWorld>, buffer: VkBuffer) -> (VkSemaphore, VkCommandBuffer) {
    let gate = p.semaphore(VkSemaphoreType::TIMELINE);
    let command = p.filling(buffer);
    assert_eq!(p.submit(command, Some((gate, 1)), None, null_mut()), OK);
    (gate, command)
}

fn signal(p: &Program<SimWorld>, semaphore: VkSemaphore, value: u64) {
    let info = VkSemaphoreSignalInfo {
        semaphore,
        value,
        ..VkSemaphoreSignalInfo::new()
    };
    // SAFETY: the semaphore is live; its value is what a test is about.
    let _ = unsafe { p.rows.vkSignalSemaphore(p.at(), &raw const info) };
}

/// Each misuse, and what the test is told. In C every one is undefined behaviour; the simulated
/// library tells it from its own records, and reads no memory by a handle.
const MISUSES: &[(&str, Misuse)] = &[
    ("vkFreeMemory-memory-00677", |p| {
        let (buffer, memory) = p.buffer();
        held(p, buffer);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkFreeMemory(p.at(), memory, null()) };
    }),
    ("no live VkDeviceMemory", |p| {
        let (_, memory) = p.memory(1 << 16, 1);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkFreeMemory(p.at(), memory, null()) };
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkFreeMemory(p.at(), memory, null()) };
    }),
    ("vkDestroyBuffer-buffer-00922", |p| {
        let (buffer, _) = p.buffer();
        held(p, buffer);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkDestroyBuffer(p.at(), buffer, null()) };
    }),
    ("vkMapMemory-memory-00682", |p| {
        let mut at = null_mut();
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        let _ = unsafe { p.rows.vkMapMemory(p.at(), p.memory(1 << 16, 1).1, 0, 4096, Default::default(), &raw mut at) };
    }),
    ("vkMapMemory-memory-00678", |p| {
        let memory = p.memory(1 << 16, 4).1;
        for _ in 0..2 {
            let mut at = null_mut();
            // SAFETY: the misuse of this row, which the simulated library only looks up.
            let _ = unsafe { p.rows.vkMapMemory(p.at(), memory, 0, 4096, Default::default(), &raw mut at) };
        }
    }),
    ("vkUnmapMemory-memory-00689", |p| {
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkUnmapMemory(p.at(), p.memory(1 << 16, 4).1) };
    }),
    ("VkMemoryAllocateInfo-allocationSize-07897", |p| {
        p.memory(0, 1);
    }),
    ("vkAllocateMemory-pAllocateInfo-01714", |p| {
        p.memory(4096, 17);
    }),
    ("VkBindBufferMemoryInfo-None-10739", |p| {
        let buffer = p.unbound(4096, VkBufferUsageFlags::TRANSFER_DST_BIT);
        p.bind(buffer, p.memory(1 << 16, 1).1, 8);
    }),
    ("VkBindBufferMemoryInfo-None-10741", |p| {
        let buffer = p.unbound(8192, VkBufferUsageFlags::TRANSFER_DST_BIT);
        p.bind(buffer, p.memory(4096, 4).1, 0);
    }),
    ("VkBindBufferMemoryInfo-buffer-07459", |p| {
        let (buffer, memory) = p.buffer();
        p.bind(buffer, memory, 0);
    }),
    ("vkCmdFillBuffer-dstBuffer-00031", |p| {
        p.filling(p.unbound(1 << 16, VkBufferUsageFlags::TRANSFER_DST_BIT));
    }),
    ("vkCmdFillBuffer-dstBuffer-00029", |p| {
        let buffer = p.unbound(1 << 16, VkBufferUsageFlags::TRANSFER_SRC_BIT);
        p.bind(buffer, p.memory(1 << 16, 1).1, 0);
        p.filling(buffer);
    }),
    ("vkCmdFillBuffer-size-00027", |p| {
        let (buffer, _) = p.buffer();
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkCmdFillBuffer(p.begin(), buffer, 4096, 1 << 16, 7) };
    }),
    ("vkCmdCopyBuffer-pRegions-00117", |p| {
        let (buffer, _) = p.buffer();
        let region = VkBufferCopy {
            srcOffset: 0,
            dstOffset: 1024,
            size: 4096,
        };
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkCmdCopyBuffer(p.begin(), buffer, buffer, 1, &raw const region) };
    }),
    ("vkBeginCommandBuffer-commandBuffer-00049", |p| {
        p.begin_again(p.begin());
    }),
    ("vkBeginCommandBuffer-commandBuffer-00050", |p| {
        let command = p.begin();
        p.end(command);
        p.begin_again(command);
    }),
    ("vkEndCommandBuffer-commandBuffer-00059", |p| {
        let command = p.begin();
        p.end(command);
        p.end(command);
    }),
    ("vkQueueSubmit2-commandBuffer-03874", |p| {
        p.submit(p.begin(), None, None, null_mut());
    }),
    ("vkQueueSubmit2-commandBuffer-03874", |p| {
        // Recorded for one submission, and submitted again once that has ended.
        let command = p.filling(p.buffer().0);
        p.submit(command, None, None, null_mut());
        p.idle();
        p.submit(command, None, None, null_mut());
    }),
    ("vkQueueSubmit2-commandBuffer-03875", |p| {
        let (_, command) = held(p, p.buffer().0);
        p.submit(command, None, None, null_mut());
    }),
    ("vkQueueSubmit2-semaphore-03873", |p| {
        let binary = p.semaphore(VkSemaphoreType::BINARY);
        p.submit(null_mut(), Some((binary, 0)), None, null_mut());
    }),
    ("vkQueueSubmit2-semaphore-03868", |p| {
        let binary = p.semaphore(VkSemaphoreType::BINARY);
        for _ in 0..2 {
            p.submit(null_mut(), None, Some((binary, 0)), null_mut());
        }
    }),
    ("VkSubmitInfo2-semaphore-03882", |p| {
        let timeline = p.semaphore(VkSemaphoreType::TIMELINE);
        for value in [5, 4] {
            p.submit(null_mut(), None, Some((timeline, value)), null_mut());
        }
        p.idle();
    }),
    ("VkSemaphoreSignalInfo-value-03258", |p| {
        let timeline = p.semaphore(VkSemaphoreType::TIMELINE);
        signal(p, timeline, 5);
        signal(p, timeline, 5);
    }),
    ("VkSemaphoreSignalInfo-semaphore-03257", |p| {
        signal(p, p.semaphore(VkSemaphoreType::BINARY), 1);
    }),
    ("VkSemaphoreWaitInfo-pSemaphores-03256", |p| {
        let (binary, value) = (p.semaphore(VkSemaphoreType::BINARY), 1);
        let info = VkSemaphoreWaitInfo {
            semaphoreCount: 1,
            pSemaphores: &raw const binary,
            pValues: &raw const value,
            ..VkSemaphoreWaitInfo::new()
        };
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        let _ = unsafe { p.rows.vkWaitSemaphores(p.at(), &raw const info, 0) };
    }),
    ("vkDestroySemaphore-semaphore-05149", |p| {
        let (gate, _) = held(p, p.buffer().0);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkDestroySemaphore(p.at(), gate, null()) };
    }),
    ("vkResetFences-pFences-01123", |p| {
        let (gate, mut fence) = (p.semaphore(VkSemaphoreType::TIMELINE), null_mut());
        // SAFETY: the structure and the place are live for the call.
        assert_eq!(unsafe { p.rows.vkCreateFence(p.at(), &VkFenceCreateInfo::new(), null(), &raw mut fence) }, OK);
        p.submit(null_mut(), Some((gate, 1)), None, fence);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        let _ = unsafe { p.rows.vkResetFences(p.at(), 1, &raw const fence) };
    }),
    ("vkDestroyCommandPool-commandPool-00041", |p| {
        held(p, p.buffer().0);
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        unsafe { p.rows.vkDestroyCommandPool(p.at(), p.pool, null()) };
    }),
    ("vkCreateCommandPool-queueFamilyIndex-01937", |p| {
        let info = VkCommandPoolCreateInfo {
            queueFamilyIndex: 1,
            ..VkCommandPoolCreateInfo::new()
        };
        let mut pool = null_mut();
        // SAFETY: the misuse of this row, which the simulated library only looks up.
        let _ = unsafe { p.rows.vkCreateCommandPool(p.at(), &raw const info, null(), &raw mut pool) };
    }),
    ("VkBufferMemoryBarrier2-dstQueueFamilyIndex-09100", |p| {
        released(p, ApiConstants::QUEUE_FAMILY_FOREIGN.0);
    }),
    ("released to a queue outside the instance", |p| {
        // Filled again after it was let go of, and not taken back.
        let buffer = released(p, ApiConstants::QUEUE_FAMILY_EXTERNAL.0);
        p.submit(p.filling(buffer), None, None, null_mut());
        p.idle();
    }),
];

/// A buffer that was released to another queue family, by a submission that has ended.
fn released(p: &Program<SimWorld>, to: u32) -> VkBuffer {
    let (buffer, _) = p.buffer();
    let barrier = VkBufferMemoryBarrier2 {
        srcStageMask: VkPipelineStageFlags2::ALL_TRANSFER_BIT,
        srcQueueFamilyIndex: 0,
        dstQueueFamilyIndex: to,
        buffer,
        size: 1 << 16,
        ..VkBufferMemoryBarrier2::new()
    };
    let dependency = VkDependencyInfo {
        bufferMemoryBarrierCount: 1,
        pBufferMemoryBarriers: &raw const barrier,
        ..VkDependencyInfo::new()
    };
    let command = p.begin();
    // SAFETY: the command buffer is being recorded, and the structures are live for the call.
    unsafe { p.rows.vkCmdPipelineBarrier2(command, &raw const dependency) };
    p.end(command);
    assert_eq!(p.submit(command, None, None, null_mut()), OK);
    assert_eq!(p.idle(), OK);
    buffer
}

#[test]
fn a_program_that_breaks_a_rule_is_told_which() {
    for (i, (rule, misuse)) in MISUSES.iter().enumerate() {
        let w = world("", &format!("vulkan-misuse-{i}"));
        let p = Program::new(&w);
        misuse(&p);
        // Its device still has what it made, which is no matter here.
        core::mem::forget(p);
        let said: Vec<String> = w.take_declined().iter().map(|d| format!("{d:?}")).collect();
        assert!(said.first().is_some_and(|s| s.contains(rule)), "{rule}: {said:#?}");
    }
}

/// A device that is destroyed before what was made on it.
#[test]
fn a_device_that_goes_first_is_told_what_it_still_has() {
    let w = world("", "vulkan-children");
    let p = Program::with(&card(&w), Extensions::default());
    p.memory(4096, 1);
    let Program { device, queue, rows, .. } = p;
    drop((queue, rows));
    device.destroy().expect("the last count");
    let said = format!("{:?}", w.take_declined());
    assert!(said.contains("vkDestroyDevice-device-05137") && said.contains("1 VkDeviceMemory, 1 VkCommandPool"), "{said}");
}
