use std::{env, process::Command};

fn main() {
    for path in ["src", "rust/rules.js", "scripts/bundle.cjs"] {
        println!("cargo:rerun-if-changed={path}");
    }
    let status = Command::new("node")
        .args(["scripts/bundle.cjs", &env::var("OUT_DIR").unwrap()])
        .status()
        .expect("building the embedded site requires Node 22+ on the build machine");
    assert!(status.success(), "could not build the embedded site");
}
