//! Runs a task on tokio's runtime and calls none of its timers: the `nm` proof holds.

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    rt.block_on(async { std::hint::black_box(1) });
}
