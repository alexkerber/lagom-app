//! keyring's `crypto-rust` feature lists this crate in Cargo.lock, with a zbus 4 that has
//! RUSTSEC-2026-0724, also when only the synchronous backend is on. Cargo never builds it then.
compile_error!("lagom uses keyring's sync-secret-service; remove this stub before you turn on the async backend");
