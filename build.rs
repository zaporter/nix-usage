use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/exec.bpf.c");
    println!("cargo:rerun-if-env-changed=BPF_HEADERS");
    let libbpf = pkg_config::probe_library("libbpf").expect("libbpf development headers");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("exec.bpf.o");
    let mut clang = Command::new("clang");
    if let Some(dir) = env::var_os("BPF_HEADERS") {
        clang.arg("-I").arg(dir);
    }
    for dir in libbpf.include_paths {
        clang.arg("-I").arg(dir);
    }
    let status = clang
        .args([
            "-target",
            "bpfel",
            "-g",
            "-O2",
            "-Wall",
            "-Werror",
            "-c",
            "src/exec.bpf.c",
            "-o",
        ])
        .arg(output)
        .status()
        .expect("clang with BPF backend");
    assert!(status.success(), "failed to compile eBPF collector");
}
