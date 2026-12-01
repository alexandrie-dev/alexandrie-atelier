mod common;

use common::{done, setup, shutdown, spec};
use hoh_subprocess::{SubprocessCollect, SubprocessOutputMode};
use hoh_subprocess_local::spawn::{SpawnInternals, spawn_subprocess};

#[tokio::test]
async fn native_helper_drains_stdout_and_stderr_past_pipe_capacity_without_mixing_them() {
    let (kernel, ctx, _) = setup();
    let mut request = spec(
        r#"
        set -e
        (printf '%.0so' {1..131072}; printf 'stdout end') &
        out=$!
        (printf '%.0se' {1..131072}; printf 'stderr end') >&2 &
        err=$!
        wait "$out"
        wait "$err"
        "#,
    );
    let collect = || {
        SubprocessOutputMode::Collect(SubprocessCollect {
            max_bytes: 256 * 1024,
            spill: None,
        })
    };
    request.stdio.stdout = collect();
    request.stdio.stderr = collect();
    let process = spawn_subprocess(&ctx, request, SpawnInternals::default()).unwrap();
    assert_eq!(done(&process).await.exit_code, Some(0));

    let actual = [
        process.collected.stdout.as_ref().unwrap(),
        process.collected.stderr.as_ref().unwrap(),
    ];
    for (stream, fill, end) in [
        (actual[0], "o", "stdout end"),
        (actual[1], "e", "stderr end"),
    ] {
        let captured = stream.read_from(0);
        assert_eq!(captured.text, format!("{}{end}", fill.repeat(131_072)));
        assert_eq!(captured.next_offset, 131_072 + end.len() as u64);
        assert!(!captured.lossy);
    }
    shutdown(kernel).await;
}
