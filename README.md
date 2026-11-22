# SkipoRS

Portable **Rust application framework** implementing the native Skipo Wave 4 functional contracts on the existing ULTRST runtime layers. The crate does not require a browser, Node.js, Cloudflare or a permanent agent.

## Native modules

| Module | Responsibility |
|---|---|
| `skipo_rs::application` | Application identity, service/capability composition, deterministic lifecycle, host interfaces, cross-service workflows and UI-bound commands |
| `skipo_rs::app_env` | Ordinary downstream application environment policy: **APP_URL only**; reject database credentials |
| `skipo_rs::scaffold` | Safe, deterministic native Cargo application generation with a credential-free environment template |
| `skipo_rs::environment` | Historical schema-v2 source differential fixture and migration parser, **not** the current downstream runtime policy |

**Authoritative ownership:** `KrnlRS` executes functionality *inside* a service. `KloksRS` owns service declarations, discovery, capability and dependency ordering, and registry lifecycle. `FrnlRS` owns native semantic state/events. `FloksRS` owns reusable controls and their binding to Frnl. **SkipoRS** owns the application lifecycle and workflows *between* services.

Services are real `KrnlRS::Service` instances via `Application::register_krnl`, not success-only mocks. Host clock, filesystem/workspace, configuration and transport are explicitly injected through the `Host` trait. Missing host features produce errors.

## Public-API consumer

`consumer-smoke/` is an independent Cargo package using only public APIs. It exercises:

- Two actual services, declared capabilities and a service dependency
- Startup and deterministic dependency order
- A two-step cross-service directed acyclic graph with real output propagation
- Successful and failed Floks button actions through Frnl and Skipo command state
- Host capability and transport failure, cancellation and invalid data
- Idempotent workflow correlation, bounded retry and repeat shutdown
- Startup rollback after a partially started service fails to clean up, safe dependency retention and recovery
- An unstartable dependency graph that still disposes safely

To run the complete functional suite:

```sh
cargo fmt --all -- --check
cargo fmt --manifest-path consumer-smoke/Cargo.toml -- --check
cargo test --all-targets
cargo test --no-default-features --all-targets
cargo run --example scaffold_consumer
cargo run --manifest-path consumer-smoke/Cargo.toml
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
```

The GitHub Actions matrix independently performs the above checks on **Ubuntu, macOS and Windows**.

To use as an externally resolved library, declare the Git dependency in another Cargo project and pin the **verified main commit SHA**:

```toml
[dependencies]
skipo-rs = { git = "https://github.com/dinilmusick/SkipoRS", rev = "<verified-main-sha>" }
```

The separate `consumer-smoke` package uses a local Cargo path to make branch/PR tests exercise the exact source under review. It does not import source-private modules.

## Lifecycle, workflow and safety guarantees

- Runtime services start only after their transitive dependencies. Cleanup runs in reverse, with an explicit degraded state and retryable cleanup if a service fails to stop or a partly started service fails to roll back.
- Service registration can be conditioned on advertised host capabilities. Missing services and graph cycles are rejected.
- Workflow planning validates explicit edges and input mapping, produces deterministic runnable order, and preserves the failing step and underlying service error.
- Workflow retries are bounded to three extra attempts and require an explicit idempotency declaration. Repeated successful correlation identifiers return stored results instead of executing twice.
- Cancellation is cooperative **between** synchronous operations; in-flight native operations are not forcibly interrupted.
- Floks control events are delegated to Frnl. A bound application command records actual success/output/error in Frnl entity data, and unmount cleans up command state.
- `dispose` tolerates repeated calls and can retry after a partial disposal failure without transitioning already disposed services twice.

## Current limitations

The portable application runtime uses the Rust standard library and **does not claim `no_std`**. The no-default-features build verifies that disabling optional features does not break the supported host build. Host implementation is injected; desktop, OS, embedded and cloud integration each need real adapters. Existing code does not claim full TypeScript Skipo Next.js/Vite generator parity, browser runtime, Luth OAuth, remote storage providers or preemptive cancellation. Those capabilities remain in their authoritative upstream layers or future platform adapters.

The legacy `environment` module retains exact historical environment-schema-v2 regression fixtures (including infrastructure database variables) for source parity. **New downstream app scaffolds use the active APP_URL-only policy**, and MUST NOT expose system database credentials.
