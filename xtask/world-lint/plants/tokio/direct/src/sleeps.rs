//! Sleeps on tokio's real timer: the `nm` proof finds `tokio::time::sleep`.

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("a runtime");
    rt.block_on(tokio::time::sleep(std::time::Duration::from_millis(1)));
}
