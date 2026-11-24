// Cargo owns the `agent-context-service` binary for integration tests in this
// package and therefore provides `CARGO_BIN_EXE_agent-context-service` for the
// exact freshly-built executable. The contract suite remains beside the
// adapter source it exercises, but its test target belongs to this package.
#[path = "../../context-contextcore/tests/service.rs"]
mod service;

#[test]
fn invalid_startup_arguments_return_usage_errors() {
    for args in [
        &[][..],
        &["--engine", "dynamic", "--max-frame-bytes", "invalid"],
        &["--engine", "dynamic", "--cold-paging", "1,invalid,1"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_agent-context-service"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("usage:"));
    }
}
