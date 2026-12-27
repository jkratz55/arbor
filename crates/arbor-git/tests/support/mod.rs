use std::{path::Path, time::Duration};

/// Exit *inside* the marker future. Exiting in the select handler would
/// first drop the writer, triggering Tokio's kill_on_drop for its child.
pub async fn exit_during_write(
    write: impl std::future::Future<Output = anyhow::Result<arbor_app::operations::Receipt>>,
    marker: &Path,
    code: i32,
) -> ! {
    tokio::select! {
        result = write => panic!("Git did not pause at {marker:?}: {result:?}"),
        _ = async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            std::process::exit(code);
        } => unreachable!(),
        _ = tokio::time::sleep(Duration::from_secs(30)) => panic!("Timed out waiting for {marker:?}"),
    }
}
