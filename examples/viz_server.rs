//! Standalone launcher for the Rust visualization server (no sensor required).
//!
//! Handy for trying the visualization without a connected co2 monitor, e.g.:
//!
//! ```bash
//! cargo run --features pc --example viz_server            # listens on 0.0.0.0:51000
//! cargo run --features pc --example viz_server -- 127.0.0.1:51999  # custom address
//! ```
//!
//! It serves the `log.csv` in the current working directory, exactly like the
//! `--with-rust-visualization` flag of the CLI does.
fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| {
        co2_monitor::visualization::DEFAULT_LISTEN_ADDR.to_string()
    });
    co2_monitor::visualization::spawn_server(&addr);
    std::thread::park();
}