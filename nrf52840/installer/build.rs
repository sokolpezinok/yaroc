use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SOFTDEVICE_LEN: u64 = 156 * 1024;
const MAX_BOOTLOADER_LEN: u64 = 32 * 1024;
const MAX_APP_LEN: u64 = 312 * 1024;
const MAX_TOTAL_PAYLOAD_LEN: u64 = 508 * 1024;

fn payload_path(env_var: &str, max_len: u64) -> (PathBuf, u64) {
    println!("cargo:rerun-if-env-changed={env_var}");
    let raw = env::var(env_var).unwrap_or_else(|_| {
        panic!("{env_var} must be set when building with --features embed-payloads")
    });
    let path = PathBuf::from(raw);
    let canonical = fs::canonicalize(&path).unwrap_or_else(|err| {
        panic!(
            "Failed to resolve {env_var} ({}): {err}",
            path.display()
        )
    });
    println!("cargo:rerun-if-changed={}", canonical.display());

    let len = fs::metadata(&canonical)
        .unwrap_or_else(|err| {
            panic!(
                "Failed to stat {env_var} ({}): {err}",
                canonical.display()
            )
        })
        .len();
    assert!(len > 0, "{env_var} ({}) is empty", canonical.display());
    assert!(
        len <= max_len,
        "{env_var} ({}) is {len} bytes, exceeds maximum of {max_len} bytes",
        canonical.display()
    );
    (canonical, len)
}

fn format_embedded_static(name: &str, path: &Path, len: u64) -> String {
    let path_str = path
        .to_str()
        .unwrap_or_else(|| panic!("Non-UTF-8 payload path for {name}: {}", path.display()));
    format!(
        "#[unsafe(link_section = \".payload\")]\nstatic {name}: [u8; {len}] = *include_bytes!({path_str:?});\n"
    )
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("memory.x", out.join("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");

    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");

    let embed_payloads = env::var_os("CARGO_FEATURE_EMBED_PAYLOADS").is_some();
    let payloads_rs = if embed_payloads {
        let (sd_path, sd_len) = payload_path("YAROC_SOFTDEVICE_BIN", MAX_SOFTDEVICE_LEN);
        let (bl_path, bl_len) = payload_path("YAROC_BOOTLOADER_BIN", MAX_BOOTLOADER_LEN);
        let (app_path, app_len) = payload_path("YAROC_APP_BIN", MAX_APP_LEN);

        let total = sd_len + bl_len + app_len;
        assert!(
            total <= MAX_TOTAL_PAYLOAD_LEN,
            "Combined payload size {total} bytes exceeds PAYLOAD window of {MAX_TOTAL_PAYLOAD_LEN} bytes"
        );

        format!(
            "{}\n{}\n{}",
            format_embedded_static("SOFTDEVICE", &sd_path, sd_len),
            format_embedded_static("BOOTLOADER", &bl_path, bl_len),
            format_embedded_static("APP", &app_path, app_len),
        )
    } else {
        "\
static SOFTDEVICE: [u8; 0] = [];
static BOOTLOADER: [u8; 0] = [];
static APP: [u8; 0] = [];
"
        .to_string()
    };

    fs::write(out.join("payloads.rs"), payloads_rs).unwrap();
}
