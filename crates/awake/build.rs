//! Compiles mechanism B in only when P0 validated it (`B_SUPPORTED=1` in
//! docs/p0-results.md) or when a test build forces it (`AWAKE_FORCE_B=1`). SPEC §7.1.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(b_supported)");
    println!("cargo::rerun-if-env-changed=AWAKE_FORCE_B");
    let results = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/p0-results.md");
    println!("cargo::rerun-if-changed={results}");
    let validated = std::fs::read_to_string(results)
        .map(|s| s.lines().any(|l| l.trim() == "B_SUPPORTED=1"))
        .unwrap_or(false);
    let forced = std::env::var("AWAKE_FORCE_B")
        .map(|v| v == "1")
        .unwrap_or(false);
    if validated || forced {
        println!("cargo::rustc-cfg=b_supported");
    }
    if forced && !validated {
        println!("cargo::warning=mechanism B forced on (AWAKE_FORCE_B=1): test build only");
    }
}
