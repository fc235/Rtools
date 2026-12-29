use super::*;
use serde_json::json;

#[cfg(windows)]
const ENTRY: &str = "main.ps1";
#[cfg(not(windows))]
const ENTRY: &str = "main.py";

fn fixture(root: &Path, folder: &str, id: &str, keyword: &str) -> PathBuf {
    let dir = root.join(folder);
    fs::create_dir(&dir).unwrap();
    let manifest = json!({
        "api_version": 1, "id": id, "name": "测试插件", "version": "1.0",
        "entry": ENTRY, "commands": [{"keyword": keyword, "title": "示例命令"}]
    });
    fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    #[cfg(windows)]
    fs::write(dir.join(ENTRY), "Set-Content ran.txt 'ran'").unwrap();
    #[cfg(not(windows))]
    fs::write(dir.join(ENTRY), "open('ran.txt', 'w').write('ran')\n").unwrap();
    dir
}

#[test]
fn discovery_does_not_run_code_and_permissions_are_specific_to_content_and_location() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = fixture(tmp.path(), "中文 示例", "test", "测试");
    let first = Catalog::load(tmp.path());
    assert_eq!(first.plugins.len(), 1, "{:?}", first.problems);
    let disabled = Approvals::default();
    assert!(!first.plugins[0].enabled(&disabled));
    let enabled = first.toggle("test", &disabled).unwrap();
    assert!(Catalog::load(tmp.path()).plugins[0].enabled(&enabled));
    assert!(first.toggle("test", &enabled).unwrap().is_empty());
    assert!(!dir.join("ran.txt").exists());
    let file = dir.join(ENTRY);
    let original = fs::read(&file).unwrap();
    fs::write(&file, "different script").unwrap();
    assert!(!Catalog::load(tmp.path()).plugins[0].enabled(&enabled));
    assert!(first.plugins[0].verify().is_err());
    fs::write(&file, original).unwrap();
    let manifest = dir.join("plugin.json");
    let data = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, data.replace("1.0", "2.0")).unwrap();
    assert!(!Catalog::load(tmp.path()).plugins[0].enabled(&enabled));
    fs::write(&manifest, data).unwrap();
    fs::rename(&dir, tmp.path().join("other")).unwrap();
    assert!(!Catalog::load(tmp.path()).plugins[0].enabled(&enabled));
}

#[test]
fn broken_manifests_are_diagnosed_without_hiding_healthy_plugins() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root, "ok", "test", "valid");
    let invalid = fixture(root, "bad-json", "bad-json", "other");
    fs::write(invalid.join("plugin.json"), "[not JSON").unwrap();
    let missing = fixture(root, "missing", "missing", "other");
    fs::remove_file(missing.join(ENTRY)).unwrap();
    let large = fixture(root, "large", "large", "other");
    fs::write(large.join("plugin.json"), vec![0; 65537]).unwrap();
    for (i, (field, value)) in [
        ("api_version", json!(2)),
        ("entry", json!(format!("../ok/{ENTRY}"))),
        ("entry", json!(r"C:\outside.exe")),
        ("entry", json!(format!(r"..\ok\{ENTRY}"))),
        ("entry", json!(format!("{ENTRY}:other.exe"))),
        ("entry", json!("main.bat")),
        ("commands", json!([])),
        (
            "commands",
            json!([{"keyword":"A","title":"1"},{"keyword":"a","title":"2"}]),
        ),
        ("commands", json!([{"keyword":"a b","title":"1"}])),
        (
            "commands",
            json!([{"keyword":"a","title":"1","on_empty":"automatic"}]),
        ),
        ("id", json!("")),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = fixture(root, &format!("bad{i}"), &format!("bad{i}"), "other");
        let path = dir.join("plugin.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest[field] = value;
        fs::write(&path, manifest.to_string()).unwrap();
    }
    let catalog = Catalog::load(root);
    assert_eq!(catalog.plugins.len(), 1);
    assert_eq!(catalog.plugins[0].meta.id, "test");
    assert_eq!(catalog.problems.len(), 14);
}

#[test]
fn duplicate_ids_are_blocked_and_a_second_plugin_cannot_capture_an_active_command() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, id, key) in [
        ("a", "dup", "one"),
        ("b", "dup", "two"),
        ("c", "first", "hi"),
        ("d", "second", "HI"),
    ] {
        fixture(tmp.path(), name, id, key);
    }
    let catalog = Catalog::load(tmp.path());
    assert_eq!(catalog.problems.len(), 2);
    assert_eq!(catalog.plugins.len(), 2);
    let enabled = catalog.toggle("first", &Approvals::default()).unwrap();
    assert!(
        catalog
            .toggle("second", &enabled)
            .unwrap_err()
            .contains("/hi")
    );
    let disabled = catalog.toggle("first", &enabled).unwrap();
    assert!(catalog.toggle("second", &disabled).is_ok());
}

#[test]
fn restoring_a_removed_folder_cannot_silently_redirect_an_approved_command() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path(), "a", "one", "hi");
    fixture(tmp.path(), "b", "two", "HI");
    let catalog = Catalog::load(tmp.path());
    let mut active = catalog.toggle("one", &Approvals::default()).unwrap();
    // The second command might have been enabled while the first was absent.
    active.extend(catalog.toggle("two", &Approvals::default()).unwrap());
    assert_eq!(catalog.commands(&active).count(), 0);
    let active = catalog.toggle("one", &active).unwrap();
    assert_eq!(catalog.commands(&active).next().unwrap().0.meta.id, "two");
}

#[test]
fn entries_are_regular_file_names_not_dos_devices_or_paths() {
    for name in [
        "CON.exe",
        "AUX.test.ps1",
        "PRN.ps1",
        "Nul.exe",
        "COM1.exe",
        "lpt2.ps1",
        "COM².exe",
        "main.ps1:more.exe",
        r"C:\tool.exe",
        "../tool.exe",
        "CON.py",
        "AUX.test.sh",
        "PRN.zsh",
        "Nul.bin",
        "COM1.py",
        "lpt2.sh",
        "COM².bin",
        "main.py:more.py",
        "/usr/bin/tool.py",
        "../tool.py",
        "sub/tool.sh",
        "a..b.py",
        "main.bat",
    ] {
        let manifest = json!({
            "api_version": 1, "id": "test", "name": "test", "version": "1",
            "entry": name, "commands": [{"keyword": "abc", "title": "test"}]
        });
        assert!(
            Manifest::parse(manifest.to_string().as_bytes()).is_err(),
            "{name}"
        );
    }

    #[cfg(not(windows))]
    {
        for valid in [
            "main.py",
            "run.sh",
            "script.zsh",
            "tool.bin",
            "测试 程序.bin",
        ] {
            let manifest = json!({
                "api_version": 1, "id": "test", "name": "test", "version": "1",
                "entry": valid, "commands": [{"keyword": "abc", "title": "test"}]
            });
            assert!(
                Manifest::parse(manifest.to_string().as_bytes()).is_ok(),
                "{valid}"
            );
        }
        for rejected in ["main.ps1", "tool.exe"] {
            let manifest = json!({
                "api_version": 1, "id": "test", "name": "test", "version": "1",
                "entry": rejected, "commands": [{"keyword": "abc", "title": "test"}]
            });
            assert!(
                Manifest::parse(manifest.to_string().as_bytes()).is_err(),
                "{rejected}"
            );
        }
    }
}

#[test]
fn engine_labels_match_supported_entry_extensions() {
    assert_eq!(engine_label("tool.exe"), "EXE");
    assert_eq!(engine_label("main.PS1"), "PowerShell");
    assert_eq!(engine_label("main.py"), "Python");
    assert_eq!(engine_label("run.sh"), "Shell");
    assert_eq!(engine_label("run.zsh"), "Shell");
    assert_eq!(engine_label("run.command"), "Shell");
    assert_eq!(engine_label("native.bin"), "可执行文件");
    assert_eq!(engine_label("native"), "可执行文件");
}

#[test]
fn adding_an_example_never_overwrites_a_local_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugins");
    assert!(Catalog::load(&root).problems.is_empty());
    install_example(&root).unwrap();
    let plugin = &Catalog::load(&root).plugins[0];
    assert_eq!(plugin.meta.id, "text-tools");
    let script = plugin.dir.join(&plugin.meta.entry);
    fs::write(&script, "local edits").unwrap();
    assert!(install_example(&root).is_err());
    assert_eq!(fs::read_to_string(&script).unwrap(), "local edits");
}

#[test]
fn wire_protocol_is_utf8_json_and_output_is_data_not_actions() {
    use runtime::{parse_reply, request};
    let input = "中文  \"quote\" | $(literal) & 42";
    let bytes = request("upper", input);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({"api_version":1, "command":"upper", "input":input})
    );
    for bad in [
        "not JSON",
        "{}",
        r#"{"text":5}"#,
        r#"{"text":""}"#,
        r#"{"text":"\u0000"}"#,
        r#"{"text":"a","error":"b"}"#,
        r#"{"action":"launch"}"#,
    ] {
        assert!(parse_reply(bad.as_bytes()).is_err(), "{bad}");
    }
    assert_eq!(
        parse_reply(b"\xef\xbb\xbf{\"text\":\"quit\"}\r\n"),
        Ok("quit".into())
    );
    assert_eq!(parse_reply(br#"{"error":"oops"}"#), Err("oops".into()));
    assert!(parse_reply(&vec![0; 65537]).unwrap_err().contains("64 KiB"));
}

#[test]
#[ignore = "runs the bundled example plugin from an isolated plugin directory"]
fn live_powershell_example() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("临时 插件");
    install_example(&root).unwrap();
    let plugin = &Catalog::load(&root).plugins[0];
    let (_stop, cancelled) = std::sync::mpsc::channel();
    let run = |cmd, text| {
        runtime::execute(
            plugin,
            cmd,
            text,
            &cancelled,
            std::time::Duration::from_secs(10),
        )
    };
    assert_eq!(
        run("upper", "hello 世界 ' \" & $(not-a-command)"),
        Ok("HELLO 世界 ' \" & $(NOT-A-COMMAND)".into())
    );
    assert_eq!(run("lower", "TEST  ÄÖ"), Ok("test  äö".into()));
    assert_eq!(run("length", "中文🦀"), Ok("3".into()));
    assert!(run("upper", "").unwrap_err().contains("请输入文字"));
}

#[test]
#[ignore = "compiles and runs a temporary test-only native plugin"]
fn live_native_plugin_health_limits_and_cancellation() {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    #[cfg(windows)]
    let native_entry = "测试 程序.exe";
    #[cfg(not(windows))]
    let native_entry = "测试 程序.bin";

    let tmp = tempfile::tempdir().unwrap();
    let dir = fixture(tmp.path(), "native 测试", "native", "check");
    let path = dir.join("plugin.json");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace(ENTRY, native_entry),
    )
    .unwrap();
    fs::write(dir.join("fixture.rs"), r##"
        fn main() {
            use std::io::Read;
            assert!(std::path::Path::new("plugin.json").exists());
            if std::env::args().nth(1).is_some() {
                std::thread::sleep(std::time::Duration::from_millis(900));
                std::fs::write("orphan", "unexpected").unwrap();
                return;
            }
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input).unwrap();
            assert!(input.contains("check"));
            if input.contains("large") { println!("{}", "x".repeat(70000)); }
            else if input.contains("fail") { eprintln!("fixture error"); std::process::exit(4); }
            else if input.contains("hang") {
                std::process::Command::new(std::env::current_exe().unwrap()).arg("child").spawn().unwrap();
                std::fs::write("started", "ok").unwrap();
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            else { print!("{}", r#"{"text":"ok 你好"}"#); }
        }
    "##).unwrap();
    assert!(
        std::process::Command::new("rustc")
            .arg(dir.join("fixture.rs"))
            .arg("-o")
            .arg(dir.join(native_entry))
            .status()
            .unwrap()
            .success()
    );
    let plugin = &Catalog::load(tmp.path()).plugins[0];
    let (stop, cancelled) = mpsc::channel();
    let run = |text: &str, ms| {
        runtime::execute(plugin, "check", text, &cancelled, Duration::from_millis(ms))
    };
    assert_eq!(run(&"中".repeat(5000), 3000), Ok("ok 你好".into()));
    assert!(run("fail", 3000).unwrap_err().contains("fixture error"));
    assert!(run("large", 3000).unwrap_err().contains("64 KiB"));
    assert!(run("hang", 450).unwrap_err().contains("超时"));
    assert!(dir.join("started").exists());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(stop);
    });
    let start = Instant::now();
    assert!(run("hang", 5000).unwrap_err().contains("取消"));
    assert!(start.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!dir.join("orphan").exists());
}
