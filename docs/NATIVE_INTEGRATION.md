# SkipoRS Wave 4 native integration

This branch incorporates the previous environment-v2 and native scaffold PR stack, then adds an actual Rust application facade.

* **KloksRS** owns service declaration, capability lookup, deterministic dependency order and lifecycle state.
* **KrnlRS** executes real single-service functionality.
* **FrnlRS + FloksRS** own semantic events, UI control state and widget lifecycle.
* **SkipoRS** coordinates application composition, dependency-safe startup/teardown, cancellation, bounded idempotent retry and cross-service output propagation.
* Host clocks, storage, transport and configuration are injected interfaces. Unsupported operations return an error.
* Ordinary generated cloud apps require only `APP_URL`. The legacy v2 environment parser is retained for pinned historical source-differential tests, not as a downstream deployment policy.

Run `cargo test --all-targets`, `cargo run --manifest-path consumer-smoke/Cargo.toml`, `cargo clippy --all-targets -- -D warnings` and the cross-platform workflow. The consumer crate depends only on public APIs.

This is a staged integration and does not claim full canonical TypeScript generator parity, browser support, cancellation during synchronous in-flight calls or a no-std build.
