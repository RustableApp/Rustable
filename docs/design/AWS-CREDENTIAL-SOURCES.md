# AWS credential sources and refresh

Implemented for DynamoDB and Athena. Existing saved connections retain
Manual authentication and their OS-keychain secret envelope. Explicit choices
are Named profile and Default credential chain. Only the source selection and
profile name belong in connection JSON; resolved secrets never do.

Use the official AWS Rust SDK provider implementations:

- [Credential providers and identity caching](https://docs.aws.amazon.com/sdk-for-rust/latest/dg/credproviders.html)
- [Profile provider](https://docs.rs/aws-config/latest/aws_config/profile/struct.ProfileFileCredentialsProvider.html)
- [Default chain](https://docs.rs/aws-config/latest/aws_config/default_provider/credentials/struct.DefaultCredentialsChain.html)

Named profile must use the profile provider directly, so environment access keys
cannot silently override the explicitly selected profile. Default chain follows
SDK precedence. Both may use SDK-supported role, SSO, web identity, container or
instance sources. Configured `credential_process` helpers use the pinned AWS SDK profile resolution
with Rustable's bounded process runner (see `vendor/aws-config/RUSTABLE-PATCH.md`).
The form discloses helper execution and its limits. Rustable does not install a CLI or launch a login
flow implicitly. External login prerequisites need an actionable error.

Provider construction and resolution run on the backend worker, with cancellation
and a finite deadline. Reuse credentials until the refresh window, then request a
fresh identity before signing the next operation. No refresh-triggered replay of a
service write. Failure before signing is known not dispatched. Preserve the
existing one-exchange service path when credentials are cached. STS/SSO/metadata
exchanges belong to initial resolution or refresh and must be reported separately.

The SDK caches parsed profile files; reconnect recreates the provider to pick up
file changes. Credential expiry/renewal is distinct from rereading changed static
configuration. The service region remains explicit in the connection form.

Qualification uses isolated profile files and injectable provider fixtures:
manual compatibility, source serialization without secrets, exact profile choice,
cache hit/expiry refresh, cancellation/deadline, pre-dispatch auth failures and no
service write retry. Native forms must be inspected in both themes. Actual cloud
SSO/role qualification requires external accounts and is not implied by fixtures.


## Implementation evidence

`aws_identity.rs` owns the official SDK provider and an expiry-aware cache on the
backend worker. Named profiles use `ProfileFileCredentialsProvider` directly;
Default chain uses `DefaultCredentialsChain`. When the provider supplies an expiry, refresh occurs before expiry (20% of
remaining lifetime, capped at 60 seconds). Static credentials, including manually copied session tokens without provider
expiry metadata, remain cached until reconnect and cannot be automatically renewed. Provider retry attempts are one; Rustable never retries the service
request. Manual mode does not create an additional runtime or consult AWS files.

Credential discovery/refresh has a 30-second deadline and observes cancellation
while awaiting the SDK. Provider errors are sanitized and classified as known
not dispatched, so a Dynamo write is rejected rather than marked unknown. Only
post-dispatch transport uncertainty enters unknown-outcome reconciliation.

Four focused provider tests passed: isolated named-profile selection; credential
cache hit/expiry refresh; stalled-provider deadline/cancellation; persisted Manual
compatibility and expired credential rejection. Current manual Dynamo tests (18)
also passed. The socket-level no-dispatch assertion also passed. No user AWS files, accounts, metadata service or external login were accessed.

Actual dark Named profile and light Default chain forms were inspected at 760
points: `target/connection-expansion-review/aws-dynamo-profile-760.png` and
`aws-athena-default-760.png`. Athena's longer form scrolls above its fixed footer.

Cold profile-file identity resolution adds no network exchange; cached identities
add none. Cloud SSO/STS/web-identity/container/instance resolution may add SDK
exchanges on first use or refresh; their exact account-dependent count and WAN
cost have not been measured. Actual AWS SSO/role refresh qualification remains an
external-account gap. Neither local fixtures nor the provider API tests claim
cloud authentication certification.


## Bounded credential-process qualification

The pinned aws-config 1.13.4 patch preserves the official named-profile, default
chain and nested source-profile role resolution. process-wrap 10.0.1 establishes
Unix process groups / Windows Job Objects. Each invocation has null stdin,
128 KiB stdout and 64 KiB stderr caps, and a 20-second deadline. An isolated
owner thread/runtime kills and waits for the process group on failure/cancellation;
dropping the SDK future joins that owner before returning. Successful helper
output also terminates any remaining group descendants. Captured credentials are
zeroized; command text, stdout and stderr never enter diagnostics.

Four native macOS ARM64 tests passed: successful credentials and redacted failures;
real SDK named-profile process selection/Expiration; both output caps; cancellation
of a silent direct child and a grandchild retaining pipes, with PID disappearance
checked after return. The real 20-second internal deadline test also passed in 20.02 seconds, including
kill/reap verification. Raw logs are in `target/connection-expansion/aws-process/`.
Tests construct disposable commands and profile files; no user's profile/helper
is invoked. Windows Job Object execution remains unrun on this Mac. Deliberately
escaping a Unix process group is outside lifecycle containment; this is not an
untrusted-code sandbox.
