# Rustable credential-process patch

Upstream: `aws-config` **1.13.4**, crates.io source package, Apache-2.0.
The original `LICENSE`, README and source headers are retained (the upstream
crate package does not contain a separate NOTICE file).

The official profile/default-chain implementation is preserved, including nested
`source_profile` assume-role chains, process JSON validation and expiry metadata.
Only external process execution and its diagnostic redaction are changed:

- `credential_process/bounded.rs`: an isolated worker/runtime owns process-wrap
  10.0.1 Unix process-group / Windows Job Object containment, null stdin,
  concurrent 128 KiB stdout / 64 KiB stderr limits and a 20-second deadline.
- Dropping the provider future signals cancellation and joins the owner; the owner
  kills and waits for the child group on cancellation, timeout or capture failure.
  Pipe futures close before teardown. This avoids asynchronous orphan cleanup
  racing a subsequent request or the destruction of the caller's SDK runtime.
- Captured credential bytes are zeroized on every path, including dropped results.
- Command text and stderr/stdout are excluded from tracing and errors, including
  parse errors. Even a command's first token can contain a secret assignment.
- Cargo adds optional process-wrap and zeroize, enabled only by the existing
  `credentials-process` feature; other SDK providers remain unchanged.

This is process lifecycle containment, not a sandbox for arbitrary untrusted
programs. A process deliberately escaping its Unix session/group is outside this
mechanism. Windows native lifecycle checks require a Windows test runner.

Rustable's tests use disposable, explicitly constructed commands/profile files,
never the user's AWS configuration or credential helpers. Qualification evidence
is recorded in `docs/design/AWS-CREDENTIAL-SOURCES.md` in the parent repository.
