//! Integration tests for `acu-cli` shortcut injection guards and helpers.

#[allow(dead_code)]
#[path = "../src/shortcut.rs"]
mod shortcut;

use std::fs;
use tempfile::TempDir;

#[test]
fn shortcut_install_status_remove_and_backup() {
    let dir = TempDir::new().unwrap();
    let bindings = dir.path().join("bindings.lua");
    fs::write(&bindings, "o.bind(\"SUPER + T\", \"Terminal\", \"foot\")\n").unwrap();

    let st0 = shortcut::manage_hypr_shortcut_with_cmd(
        "status",
        "CTRL + SPACE",
        Some(&bindings),
        false,
        "/usr/bin/acu",
    )
    .unwrap();
    assert_eq!(st0["installed"], false);

    let inst = shortcut::manage_hypr_shortcut_with_cmd(
        "install",
        "CTRL + SPACE",
        Some(&bindings),
        false,
        "/usr/bin/acu",
    )
    .unwrap();
    assert_eq!(inst["installed"], true);
    assert_eq!(inst["key"], "CTRL + SPACE");

    let content = fs::read_to_string(&bindings).unwrap();
    assert!(content.contains("o.bind(\"SUPER + T\", \"Terminal\", \"foot\")"));
    assert!(content.contains(
        "o.bind(\"CTRL + SPACE\", \"Antigravity Computer Use\", \"/usr/bin/acu toggle\") -- acu-shortcut"
    ));

    // Backup must have been created with original contents.
    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("bindings.lua.bak.")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    let bak_text = fs::read_to_string(backups[0].path()).unwrap();
    assert_eq!(bak_text, "o.bind(\"SUPER + T\", \"Terminal\", \"foot\")\n");

    let st1 = shortcut::manage_hypr_shortcut_with_cmd(
        "status",
        "CTRL + SPACE",
        Some(&bindings),
        false,
        "/usr/bin/acu",
    )
    .unwrap();
    assert_eq!(st1["installed"], true);
    assert_eq!(st1["lines"].as_array().unwrap().len(), 1);

    let rem = shortcut::manage_hypr_shortcut_with_cmd(
        "remove",
        "CTRL + SPACE",
        Some(&bindings),
        false,
        "/usr/bin/acu",
    )
    .unwrap();
    assert_eq!(rem["installed"], false);
    let after = fs::read_to_string(&bindings).unwrap();
    assert!(!after.contains("-- acu-shortcut"));
    assert!(after.contains("SUPER + T"));
}

#[test]
fn shortcut_rejects_lua_injection_in_key_and_path() {
    let dir = TempDir::new().unwrap();
    let bindings = dir.path().join("bindings.lua");
    fs::write(&bindings, "-- clean\n").unwrap();

    let bad_keys = [
        "CTRL\") os.execute(\"id\") --",
        "SUPER + SPACE\nmalicious",
        "ALT\\nSPACE",
        "SUPER + 'A'",
        "A;B",
        "",
        &"A".repeat(65),
    ];
    for bad in bad_keys {
        let res = shortcut::manage_hypr_shortcut_with_cmd(
            "install",
            bad,
            Some(&bindings),
            false,
            "/usr/bin/acu",
        );
        assert!(res.is_err(), "expected key to be rejected: {bad:?}");
    }

    let bad_paths = [
        "/tmp/acu\" toggle\nos.execute(\"id\")",
        "/tmp/acu'test",
        "/tmp/acu\\evil",
        "/tmp/acu\nevil",
        "/tmp/acu\revil",
    ];
    for bad in bad_paths {
        let res = shortcut::manage_hypr_shortcut_with_cmd(
            "install",
            "CTRL + SPACE",
            Some(&bindings),
            false,
            bad,
        );
        assert!(res.is_err(), "expected path to be rejected: {bad:?}");
    }

    // File must remain untouched and no backup written on rejected inputs.
    assert_eq!(fs::read_to_string(&bindings).unwrap(), "-- clean\n");
    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".bak."))
        .collect();
    assert!(backups.is_empty());
}
