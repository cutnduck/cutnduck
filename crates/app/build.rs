fn main() {
    // which build this is, for the log and problem reports (every build says 0.1.0)
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short=10", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    let dirty = std::process::Command::new("git")
        // the workflows rewrite the licence list (its libraries differ between systems): not a change
        .args([
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--",
            ":(top)",
            ":(top,exclude)ui/licenses.txt",
        ])
        .output()
        .is_ok_and(|o| !o.stdout.is_empty());
    println!(
        "cargo:rustc-env=CUTNDUCK_COMMIT={commit}{}",
        if dirty { "+" } else { "" }
    );
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
    println!("cargo:rerun-if-changed=../../.git/index");
    tauri_build::build()
}
