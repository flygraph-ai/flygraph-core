// tests/oracle.rs is read-only and three of its own tests exceed the cognitive-complexity threshold,
// so it is compiled here as a module (Cargo.toml sets `autotests = false`) and the lint is allowed
// on the `mod` line instead of inside the file. Its sharp-case suite still runs as `oracle::tests`.
#[allow(clippy::cognitive_complexity)]
mod oracle;
