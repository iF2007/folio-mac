fn main() {
    #[cfg(target_os = "macos")]
    {
        // Phase 2 hook: compile `swift-bridge/` (<200 LOC CoreGraphics/PDFKit tile & char-rect bridge)
        // and link Apple Accelerate (`vDSP`) / CoreGraphics / PDFKit frameworks here.
        println!("cargo:rustc-link-lib=framework=Accelerate");
    }

    tauri_build::build();
}
