use std::path::PathBuf;

fn main() {
    let is_macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");

    if is_macos {
        println!("cargo:rerun-if-changed=src/slirp_bridge.c");
        println!("cargo:rerun-if-changed=src/audio_queue_bridge.c");
        println!("cargo:rerun-if-changed=src/thread_qos.c");
        println!("cargo:rerun-if-changed=../../tools/portwyn_thread_qos.h");
        cc::Build::new()
            .file("src/thread_qos.c")
            .include("../../tools")
            .compile("portwyn_thread_qos");
        let mut bridge = cc::Build::new();
        bridge.file("src/slirp_bridge.c");
        bridge.warnings(true);
        println!("cargo:rerun-if-env-changed=PORTWYN_SLIRP_PREFIX");
        if let Some(prefix) = std::env::var_os("PORTWYN_SLIRP_PREFIX") {
            let prefix = PathBuf::from(prefix);
            let lib = prefix.join("lib");
            let include = prefix.join("include/slirp");
            let library = lib.join("libslirp.0.dylib");
            assert!(
                library.is_file(),
                "missing pinned libslirp: {}",
                library.display()
            );
            println!("cargo:rerun-if-changed={}", library.display());
            println!("cargo:rerun-if-changed={}", include.display());
            // ld64 has no `-l:path`; rustc passes a verbatim path as `-l<path>`.
            println!("cargo:rustc-link-search=native={}", lib.display());
            println!("cargo:rustc-link-lib=dylib=slirp");
            bridge.include(include);
        } else {
            let slirp = pkg_config::Config::new()
                .atleast_version("4.0")
                .probe("slirp")
                .expect("macOS Portwyn builds require libslirp and its pkg-config metadata");
            bridge.includes(slirp.include_paths);
        }
        bridge.compile("portwyn_slirp_bridge");
        cc::Build::new()
            .file("src/audio_queue_bridge.c")
            .warnings(true)
            .compile("portwyn_audio_queue_bridge");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
    }

    if std::env::var_os("CARGO_FEATURE_VENUS").is_none() {
        return;
    }

    let directory = std::env::var("PORTWYN_VIRGL_LIB_DIR").unwrap_or_else(|_| {
        panic!("the venus feature requires PORTWYN_VIRGL_LIB_DIR to name the native virglrenderer library directory")
    });
    println!("cargo:rerun-if-env-changed=PORTWYN_VIRGL_LIB_DIR");
    println!("cargo:rustc-link-search=native={directory}");
    println!("cargo:rustc-link-lib=dylib=virglrenderer");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{directory}");
}
