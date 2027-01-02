fn main() {
    #[cfg(target_os = "macos")]
    {
        compile_swift_bridge();
    }

    tauri_build::build();
}

#[cfg(target_os = "macos")]
fn compile_swift_bridge() {
    use std::path::PathBuf;
    use std::process::Command;

    let bridge_src = PathBuf::from("swift-bridge/FolioPdfBridge.swift");
    println!("cargo:rerun-if-changed={}", bridge_src.display());
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR missing"));
    let lib_path = out_dir.join("libFolioPdfBridge.a");
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "aarch64".into());
    let swift_target = if target_arch == "aarch64" {
        "arm64-apple-macosx14.0"
    } else {
        "x86_64-apple-macosx14.0"
    };

    let status = Command::new("swiftc")
        .args([
            "-emit-library",
            "-static",
            "-parse-as-library",
            "-module-name",
            "FolioPdfBridge",
            "-target",
            swift_target,
            "-O",
            "-whole-module-optimization",
            "-o",
        ])
        .arg(&lib_path)
        .arg(&bridge_src)
        .status()
        .expect("failed to invoke swiftc for FolioPdfBridge.swift");

    if !status.success() {
        panic!("swiftc failed to compile FolioPdfBridge.swift with status {status}");
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=FolioPdfBridge");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
    println!("cargo:rustc-link-lib=framework=ImageIO");
    println!("cargo:rustc-link-lib=framework=PDFKit");
    println!("cargo:rustc-link-lib=framework=Vision");
    println!("cargo:rustc-link-lib=framework=Accelerate");
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");

    // Add Swift runtime library search paths so Rust links Swift stdlib symbols cleanly.
    if let Ok(output) = Command::new("swiftc")
        .args(["-target", swift_target, "-print-target-info"])
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for path in extract_runtime_library_paths(&stdout) {
                println!("cargo:rustc-link-search=native={path}");
            }
        }
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

#[cfg(target_os = "macos")]
fn extract_runtime_library_paths(json_text: &str) -> Vec<String> {
    let Some(idx) = json_text.find("\"runtimeLibraryPaths\"") else {
        return Vec::new();
    };
    let rest = &json_text[idx..];
    let Some(start) = rest.find('[') else {
        return Vec::new();
    };
    let Some(end) = rest[start..].find(']') else {
        return Vec::new();
    };
    let inner = &rest[start + 1..start + end];
    inner
        .split(',')
        .filter_map(|part| {
            let trimmed = part.trim().trim_matches('"');
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect()
}
