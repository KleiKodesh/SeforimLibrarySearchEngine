//! Build information for `se_build_info` (ffi.rs): the git commit the library is built from
//! (`SEFORIM_BUILD_SHA` when set, as CI sets it; else `git rev-parse HEAD`; empty when neither
//! answers), the target triple and the profile.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=SEFORIM_BUILD_SHA");
    let sha = match env::var("SEFORIM_BUILD_SHA") {
        Ok(s) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => git_sha().unwrap_or_default(),
    };
    println!("cargo:rustc-env=SEFORIM_BUILD_SHA={sha}");
    println!(
        "cargo:rustc-env=SEFORIM_BUILD_TARGET={}",
        env::var("TARGET").unwrap_or_default()
    );
    println!(
        "cargo:rustc-env=SEFORIM_BUILD_PROFILE={}",
        env::var("PROFILE").unwrap_or_default()
    );
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}

/// HEAD's commit; asks to run again when HEAD or the branch it names moves.
fn git_sha() -> Option<String> {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").ok()?);
    let sha = git(&dir, &["rev-parse", "HEAD"])?;
    let mut watch = vec![git(&dir, &["rev-parse", "--git-path", "HEAD"])?];
    if let Some(branch) = git(&dir, &["symbolic-ref", "-q", "HEAD"]) {
        watch.extend(git(&dir, &["rev-parse", "--git-path", &branch]));
    }
    watch.extend(git(&dir, &["rev-parse", "--git-path", "packed-refs"]));
    for p in watch {
        let p = if Path::new(&p).is_absolute() {
            PathBuf::from(p)
        } else {
            dir.join(p)
        };
        // a path that does not exist would make cargo run this script on every build
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
    Some(sha)
}
