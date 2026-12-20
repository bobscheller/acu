use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_wayland_scanner(mode: &str, xml_path: &Path, out_path: &Path) {
    let status = Command::new("wayland-scanner")
        .arg(mode)
        .arg(xml_path)
        .arg(out_path)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "Failed to execute `wayland-scanner {} {} {}`: {}",
                mode,
                xml_path.display(),
                out_path.display(),
                e
            )
        });
    assert!(
        status.success(),
        "`wayland-scanner {} {} {}` exited with {}",
        mode,
        xml_path.display(),
        out_path.display(),
        status
    );
}

fn pkg_config_cflags(libs: &[&str]) -> Vec<String> {
    let output = Command::new("pkg-config")
        .arg("--cflags")
        .args(libs)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute pkg-config --cflags {:?}: {}", libs, e));
    assert!(
        output.status.success(),
        "pkg-config --cflags {:?} failed: {}",
        libs,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=csrc/acu_wl_input.c");
    println!("cargo:rerun-if-changed=csrc/protocols/wlr-virtual-pointer-unstable-v1.xml");
    println!("cargo:rerun-if-changed=csrc/protocols/virtual-keyboard-unstable-v1.xml");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "linux" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let proto_dir = manifest_dir.join("csrc").join("protocols");

    let wlr_xml = proto_dir.join("wlr-virtual-pointer-unstable-v1.xml");
    let wlr_h = out_dir.join("wlr-virtual-pointer-unstable-v1-client-protocol.h");
    let wlr_c = out_dir.join("wlr-virtual-pointer-unstable-v1-protocol.c");

    let vk_xml = proto_dir.join("virtual-keyboard-unstable-v1.xml");
    let vk_h = out_dir.join("virtual-keyboard-unstable-v1-client-protocol.h");
    let vk_c = out_dir.join("virtual-keyboard-unstable-v1-protocol.c");

    run_wayland_scanner("client-header", &wlr_xml, &wlr_h);
    run_wayland_scanner("private-code", &wlr_xml, &wlr_c);
    run_wayland_scanner("client-header", &vk_xml, &vk_h);
    run_wayland_scanner("private-code", &vk_xml, &vk_c);

    let mut build = cc::Build::new();
    build
        .file(manifest_dir.join("csrc").join("acu_wl_input.c"))
        .file(&wlr_c)
        .file(&vk_c)
        .include(&out_dir)
        .opt_level(2)
        .flag("-O2")
        .flag("-Wall")
        .flag("-Wextra")
        .flag("-Wformat=2")
        .flag("-Wformat-security")
        .flag("-fstack-protector-strong")
        .flag("-D_FORTIFY_SOURCE=2");

    let cflags = pkg_config_cflags(&["wayland-client", "xkbcommon"]);
    let mut iter = cflags.into_iter();
    while let Some(flag) = iter.next() {
        if let Some(inc) = flag.strip_prefix("-I") {
            if !inc.is_empty() {
                build.include(inc);
            } else if let Some(next_inc) = iter.next() {
                build.include(next_inc);
            }
        } else {
            build.flag(&flag);
        }
    }

    build.compile("acu_wl_input");

    println!("cargo:rustc-link-lib=wayland-client");
    println!("cargo:rustc-link-lib=xkbcommon");
    println!("cargo:rustc-link-arg=-Wl,-z,relro,-z,now");
}
