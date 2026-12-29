//! Headless scene goldens. Rune paints with `--snap` (the same path as
//! `cargo run -p hello -- --snap`), at 1×, and this compares the PNG.
//!
//! Rune's text sheets treat a channel delta above 8 as a real miss (`over8` in
//! `text::pixel_compare`). `ELSECALL_UI_BLESS=1` rewrites the committed PNGs.
//! With no Metal device the test fails, unless `ELSECALL_UI_SKIP_GOLDENS=1`.

use std::path::{Path, PathBuf};

use crate::app;
use crate::theme;

// One list per test: nextest runs each test in a process of its own, so the
// scenes render side by side. Keep the tests about as long as each other.
const MEMBER_SCENES: &[&str] = &[
    "loading",
    "unavailable-first",
    "unavailable",
    "solo",
    "no-tailnet",
    "members",
    "members-selected",
    "attention-consent",
];
const PROVISIONING_SCENES: &[&str] = &[
    "members-awaiting-provisioning",
    "provisioning-starting",
    "provisioning-running",
    "tool-install-failed",
    "tool-placement-history",
    "provisioning-needs-you",
    "provisioning-ready",
    "provisioning-setup",
    "provisioning-setup-apple-id",
    "provisioning-setup-member",
    "provisioning-setup-loading",
];
const VERSION_SCENES: &[&str] = &[
    "outdated-member",
    "local-build",
    "upgrade",
    "upgrading",
    "upgrade-failed",
    "release-available",
    "release-loading",
    "release-downloading",
    "release-waiting",
    "release-installing",
    "release-reopening",
    "release-failed",
    "release-offline",
    "release-future",
    "release-fleet",
];
const ADD_MAC_SCENES: &[&str] = &[
    "add-mac-prepare",
    "add-mac-network",
    "add-mac-looking",
    "add-mac-choose",
    "add-mac-sign-in",
    "add-mac-adding",
    "add-mac-approve",
    "add-mac-firewall",
    "add-mac-firewall-failed",
    "add-mac-done",
    "add-mac-failed",
];
/// Animated scenes again later in their loop: the switch turned on, and the
/// browser's page after the click.
const TIMED: &[(&str, f64)] = &[
    ("add-mac-prepare", 2.8),
    ("add-mac-network", 3.3),
    ("add-mac-approve", 2.4),
];
const BLESS: &str =
    "ELSECALL_UI_BLESS=1 cargo test -p elsecall-ui --bin elsecall-ui scenes_match_goldens";
const CONFIGURATION_SCENES: &[&str] = &[
    "configuration-rules",
    "configuration-sync-review",
    "configuration-search",
    "configuration-no-matches",
    "configuration-toml",
    "configuration-missing",
    "configuration-invalid",
];
const APPEARANCES: &[&str] = &["light", "dark"];
const MINIMUM_WINDOW: &[&str] = &["--size", "1040x480"];
/// Channel delta rune's pixel comparison counts as more than antialiasing noise.
const CHANNEL_TOLERANCE: u8 = 8;

#[test]
fn member_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    compare_all(MEMBER_SCENES);
    let hover = tempfile::NamedTempFile::new().unwrap();
    // The demand cell of the selected MacBook at minimum width.
    std::fs::write(hover.path(), r#"[{"t":0.1,"type":"move","x":976,"y":267}]"#).unwrap();
    // Check the selected member's role pill at minimum width.
    for appearance in APPEARANCES {
        compare("members-selected", appearance, "-minimum", MINIMUM_WINDOW);
        compare(
            "members-selected",
            appearance,
            "-demand-tooltip",
            &[
                "--size",
                "1040x480",
                "--script",
                hover.path().to_str().unwrap(),
                "--at",
                "2",
            ],
        );
    }
}

#[test]
fn provisioning_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    compare_all(PROVISIONING_SCENES);
    let provision = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        provision.path(),
        r#"[{"t":0.1,"type":"move","x":360,"y":267}]"#,
    )
    .unwrap();
    for appearance in APPEARANCES {
        compare(
            "members-awaiting-provisioning",
            appearance,
            "-hover",
            &[
                "--script",
                provision.path().to_str().unwrap(),
                "--at",
                "1.5",
            ],
        );
    }
}

#[test]
fn version_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    compare_all(VERSION_SCENES);
    // Check the full header at minimum width.
    for appearance in APPEARANCES {
        compare("release-fleet", appearance, "-minimum", MINIMUM_WINDOW);
    }
}

#[test]
fn add_mac_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    compare_all(ADD_MAC_SCENES);
}

#[test]
fn add_mac_guidance_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    for (scene, at) in TIMED {
        let suffix = format!("-at{}", (at * 10.0).round() as u32);
        let at = at.to_string();
        for appearance in APPEARANCES {
            compare(scene, appearance, &suffix, &["--at", &at]);
        }
    }
    // Sign-in and approval instructions at the window's minimum size.
    for appearance in APPEARANCES {
        compare("add-mac-sign-in", appearance, "-minimum", MINIMUM_WINDOW);
        compare("add-mac-approve", appearance, "-minimum", MINIMUM_WINDOW);
        compare("add-mac-firewall", appearance, "-minimum", MINIMUM_WINDOW);
    }
}

#[test]
fn load_detail_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/load-details.json"
    );
    for appearance in APPEARANCES {
        for (suffix, at) in [
            ("-breakdown", "2.7"),
            ("-empty", "8"),
            ("-dismissed", "9.8"),
        ] {
            compare(
                "resource-load",
                appearance,
                suffix,
                &["--script", script, "--at", at],
            );
        }
    }
}

/// Compares each scene as it opens, in both appearances.
fn compare_all(scenes: &[&str]) {
    for scene in scenes {
        for appearance in APPEARANCES {
            compare(scene, appearance, "", &[]);
        }
    }
}

#[test]
fn configuration_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    for scene in CONFIGURATION_SCENES {
        for appearance in APPEARANCES {
            compare(scene, appearance, "", MINIMUM_WINDOW);
        }
    }
}

fn can_render() -> bool {
    if metal_device_count() != 0 {
        return true;
    }
    assert!(
        std::env::var_os("ELSECALL_UI_BLESS").is_none(),
        "Metal returned no devices, so the goldens cannot be blessed"
    );
    if std::env::var_os("ELSECALL_UI_SKIP_GOLDENS").is_some() {
        eprintln!("skipping goldens: ELSECALL_UI_SKIP_GOLDENS=1 (Metal enumerated no devices)");
        return false;
    }
    panic!(
        "Goldens need a Metal device. Run the test in Terminal.app, or set ELSECALL_UI_SKIP_GOLDENS=1 to skip."
    );
}

fn metal_device_count() -> usize {
    unsafe {
        let metal = libc::dlopen(
            c"/System/Library/Frameworks/Metal.framework/Metal".as_ptr(),
            libc::RTLD_LAZY,
        );
        if metal.is_null() {
            return 0;
        }
        let copy_all = libc::dlsym(metal, c"MTLCopyAllDevices".as_ptr());
        let objc = libc::dlopen(c"/usr/lib/libobjc.A.dylib".as_ptr(), libc::RTLD_LAZY);
        let sel_register = libc::dlsym(objc, c"sel_registerName".as_ptr());
        let msg_send = libc::dlsym(objc, c"objc_msgSend".as_ptr());
        if copy_all.is_null() || sel_register.is_null() || msg_send.is_null() {
            return 0;
        }
        let copy_all: unsafe extern "C" fn() -> *mut std::ffi::c_void =
            std::mem::transmute(copy_all);
        let devices = copy_all();
        if devices.is_null() {
            return 0;
        }
        let sel_register: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut std::ffi::c_void =
            std::mem::transmute(sel_register);
        let count_sel = sel_register(c"count".as_ptr());
        let send: unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> usize =
            std::mem::transmute(msg_send);
        let count = send(devices, count_sel);
        let release = sel_register(c"release".as_ptr());
        let send_void: unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) =
            std::mem::transmute(msg_send);
        send_void(devices, release);
        count
    }
}

fn compare(scene: &str, appearance: &str, suffix: &str, options: &[&str]) {
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{scene}-{appearance}{suffix}.png"));
    let bless = std::env::var_os("ELSECALL_UI_BLESS").is_some();
    if !bless && !golden.is_file() {
        panic!("missing golden {}\nbless with: {BLESS}", golden.display());
    }
    let fresh = snap(scene, appearance, options);
    if bless {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::copy(&fresh, &golden).unwrap();
        std::fs::remove_file(&fresh).ok();
        return;
    }
    check_snapshot(scene, appearance, &fresh, &golden);
    std::fs::remove_file(&fresh).ok();
}

fn check_snapshot(scene: &str, appearance: &str, fresh: &Path, golden: &Path) {
    let read = |path: &Path| {
        std::fs::read(path).unwrap_or_else(|error| {
            panic!("read {} ({error}). Bless with: {BLESS}", path.display())
        })
    };
    let rendered = read(fresh);
    let expected = read(golden);
    // Validate the renderer's output even for an exact match. Identical
    // encodings only need decoding once.
    let (fw, fh, fresh_px) = decode_png(&rendered);
    if rendered == expected {
        return;
    }
    let (gw, gh, golden_px) = decode_png(&expected);
    assert_eq!(
        (fw, fh),
        (gw, gh),
        "{scene} {appearance}: snapshot is {fw}x{fh}, golden is {gw}x{gh}"
    );
    let delta = max_delta(&fresh_px, &golden_px);
    assert!(
        delta <= CHANNEL_TOLERANCE,
        "{scene} {appearance}: max channel delta {delta} exceeds {CHANNEL_TOLERANCE} (golden {})\nbless with: {BLESS}",
        golden.display()
    );
}

fn snap(scene: &str, appearance: &str, options: &[&str]) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "elsecall-ui-{scene}-{appearance}-{}.png",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let path_arg = path.to_str().expect("temp path is utf-8").to_string();
    let mut arguments = vec![
        "--snap".into(),
        path_arg,
        "--scene".into(),
        scene.into(),
        "--theme".into(),
        appearance.into(),
        "--scale".into(),
        "1".into(),
        "--at".into(),
        "0".into(),
    ];
    arguments.extend(options.iter().map(|value| (*value).to_owned()));
    app::render_scene(arguments)
        .unwrap_or_else(|error| panic!("render {scene} {appearance}: {error}"));
    assert!(path.is_file(), "snap did not write {}", path.display());
    path
}

fn decode_png(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("invalid snapshot PNG");
    let size = reader.output_buffer_size().expect("png output size");
    let mut buffer = vec![0; size];
    let info = reader.next_frame(&mut buffer).unwrap();
    buffer.truncate(info.buffer_size());
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    (info.width, info.height, buffer)
}

fn max_delta(left: &[u8], right: &[u8]) -> u8 {
    assert_eq!(left.len(), right.len());
    // Antialiasing can change a few pixels. Skip runs of equal channels
    // with slice equality and measure every channel in differing blocks.
    left.chunks(256)
        .zip(right.chunks(256))
        .filter(|(a, b)| a != b)
        .flat_map(|(a, b)| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)))
        .max()
        .unwrap_or(0)
}

#[test]
#[should_panic(expected = "invalid snapshot PNG")]
fn identical_invalid_snapshots_still_fail_decoding() {
    let invalid = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(invalid.path(), b"broken").unwrap();
    check_snapshot("test", "light", invalid.path(), invalid.path());
}

#[test]
fn channel_comparison_keeps_the_largest_difference_including_partial_blocks() {
    let left = [0; 524];
    let mut right = left;
    assert_eq!(max_delta(&left, &right), 0);
    right[255] = CHANNEL_TOLERANCE;
    assert_eq!(max_delta(&left, &right), CHANNEL_TOLERANCE);
    right[256] = CHANNEL_TOLERANCE + 1;
    assert_eq!(max_delta(&left, &right), CHANNEL_TOLERANCE + 1);
    right[523] = u8::MAX;
    assert_eq!(max_delta(&right, &left), u8::MAX);
}

#[test]
fn storage_scenes_match_goldens() {
    if !can_render() {
        return;
    }
    let _guard = theme::serial_render();
    for appearance in APPEARANCES {
        compare("storage", appearance, "", MINIMUM_WINDOW);
        for member in ["mac-mini", "macbook-pro"] {
            let script = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(
                script.path(),
                format!(r#"[{{"t":0.1,"key":"storage:{member}"}}]"#),
            )
            .unwrap();
            compare(
                "storage",
                appearance,
                &format!("-{member}"),
                &[
                    "--size",
                    "1040x480",
                    "--script",
                    script.path().to_str().unwrap(),
                    "--at",
                    "1.1",
                ],
            );
        }
    }
}
