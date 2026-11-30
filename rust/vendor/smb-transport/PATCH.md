# Vendored patch: smb-transport 0.12.1

Only change: `src/tcp/transport.rs` sets `TCP_NODELAY` on the socket after
connect (both the std and the tokio transports). Upstream never did, which made
every SMB round trip pay a delayed-ACK penalty (measured: ~40 ms per read).
The lines are marked `PATCH (blazer-files)`. Wired in through
`[patch.crates-io]` in the workspace Cargo.toml.
