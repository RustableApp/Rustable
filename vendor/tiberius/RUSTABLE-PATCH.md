# Rustable TDS Attention recovery patch

Upstream: crates.io `tiberius` 0.13.0, package SHA-256
`e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415`.
The cached `.crate` was verified against the pre-patch root Cargo.lock before
extraction. Both upstream MIT and Apache-2.0 license files are retained. Upstream's
packaged VCS metadata records commit 7fd75bb7070fe6ea41374698abf78928bb983bda
with dirty=true; this provenance claim is the exact published package, not an
assertion that the package equals an unmodified Git commit.

Changes:

- `src/tds/stream/token.rs`: Attention draining crosses complete non-acknowledging
  response messages until a real DONE_ATTN token arrives. Normal result streams
  still stop at the original message boundary. EOF, malformed data and missing
  acknowledgements remain failures. The existing caller cancellation deadline is
  required; no success is inferred from ordinary DONE or a quiet socket.
- The same file poisons a connection when a token decoder is interrupted after
  consuming its type byte. A pending read before the type byte is consumed stays
  recoverable. It is not safe to restart a decoder in the middle of a token.
- `src/client/connection.rs`: the desynchronization error now names interrupted
  token decoding as well as command timeout. Existing poisoned-write checks stay.
- Framed protocol tests cover multiple EOM responses, an already-consumed prior
  message, absent/malformed acknowledgements and unchanged normal completion.
  A manually polled stalled stream covers partial-token cancellation versus an
  initial-byte wait, including rejection of subsequent Attention on poisoned state.

No ordinary execution request or response exchange is added. Attention remains
an exceptional recovery path. Root SQL Server code still requires acknowledged
Attention and authoritative transaction status before reuse, otherwise disconnects.
Live recovery and healthy/error checks are required separately from framed tests.

Protocol rationale:

- https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-tds/f8aa004e-bf76-4f94-bd5b-39597a888146
  (4.19.2 permits a final non-attention DONE before the acknowledging DONE.)
- https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-tds/61fb4f9d-95ec-4171-8d4b-dac4eb16149f
  (Sent Attention remains active across valid non-acknowledging responses.)

Qualification: the five new framed/partial-token tests pass. Genuine SQL Server
2022 transactional index cancellation, healthy/error/session reuse and reviewed
row cancellation checks pass. Raw logs and exact source/test-binary hashes are
retained in `target/connection-expansion/sqlserver-details/attention-protocol/`.
These do not claim transport-outage or delayed-network qualification.
