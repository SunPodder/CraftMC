use super::*;
use std::{
    collections::HashMap,
    net::TcpListener,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[test]
fn installed_list_uses_index_offline_and_applies_query_and_limit() {
    let _home = Home::new();
    graph()
        .unwrap()
        .transaction(|tx| {
            for id in ["Alpha", "beta", "gamma"] {
                tx.upsert_node(&version_key(id), None)?;
            }
            tx.set_root("profile:a:version", &version_key("Alpha"), false)?;
            tx.set_root("manual:version:Alpha", &version_key("Alpha"), true)?;
            tx.set_root("profile:b:version", &version_key("beta"), false)?;
            tx.set_root("manual:version:gamma", &version_key("gamma"), true)?;
            Ok(())
        })
        .unwrap();
    let client = Client::test("http://127.0.0.1:0".into());
    let list = |query: Option<&str>, limit| {
        list_versions(
            &client,
            true,
            query.map(str::to_owned),
            false,
            VersionSort::Newest,
            limit,
        )
        .unwrap()
        .0
    };
    assert_eq!(
        list(None, None),
        vec![
            ("Alpha".into(), "manual".into(), true),
            ("beta".into(), "automatic".into(), true),
            ("gamma".into(), "manual".into(), true),
        ]
    );
    assert_eq!(
        list(Some("A"), Some(2)),
        vec![
            ("Alpha".into(), "manual".into(), true),
            ("beta".into(), "automatic".into(), true)
        ]
    );
    assert!(list(None, Some(0)).is_empty());
    assert!(list(Some("missing"), None).is_empty());
}

#[test]
fn manifest_listing_marks_indexed_versions_without_changing_filters_or_order() {
    let _home = Home::new();
    graph()
        .unwrap()
        .transaction(|tx| {
            tx.upsert_node(&version_key("1.0"), None)?;
            tx.upsert_node(&version_key("snapshot"), None)?;
            tx.set_root("profile:a:version", &version_key("1.0"), false)?;
            tx.set_root("manual:version:snapshot", &version_key("snapshot"), true)?;
            Ok(())
        })
        .unwrap();
    let manifest = serde_json::json!({"versions": [
        {"id":"1.0", "type":"release", "releaseTime":"2024", "url":"https://example.com/1"},
        {"id":"2.0", "type":"release", "releaseTime":"2025", "url":"https://example.com/2"},
        {"id":"snapshot", "type":"snapshot", "releaseTime":"2026", "url":"https://example.com/3"}
    ]});
    let server = Fixture::new(HashMap::from([(
        "/mc/game/version_manifest_v2.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    )]));
    let client = Client::test(server.base.clone());
    assert_eq!(
        list_versions(&client, false, None, false, VersionSort::Newest, None)
            .unwrap()
            .0,
        vec![
            ("snapshot".into(), "snapshot".into(), true),
            ("2.0".into(), "release".into(), false),
            ("1.0".into(), "release".into(), true),
        ]
    );
    assert_eq!(
        list_versions(
            &client,
            false,
            Some(".0".into()),
            true,
            VersionSort::Id,
            Some(1)
        )
        .unwrap()
        .0,
        vec![("1.0".into(), "release".into(), true)]
    );
}

#[test]
fn version_listing_defaults_to_recent_results_but_installed_is_complete() {
    let _home = Home::new();
    let versions: Vec<_> = (0..25)
        .map(|i| {
            serde_json::json!({
                "id": format!("version-{i:02}"), "type": "release",
                "releaseTime": format!("{i:02}"), "url": "https://example.com/version"
            })
        })
        .collect();
    graph()
        .unwrap()
        .transaction(|tx| {
            for i in 0..25 {
                let id = format!("version-{i:02}");
                tx.upsert_node(&version_key(&id), None)?;
                tx.set_root(&format!("manual:version:{id}"), &version_key(&id), true)?;
            }
            Ok(())
        })
        .unwrap();
    let server = Fixture::new(HashMap::from([(
        "/mc/game/version_manifest_v2.json".into(),
        serde_json::to_vec(&serde_json::json!({"versions": versions})).unwrap(),
    )]));
    let client = Client::test(server.base.clone());
    let list = |installed, limit| {
        list_versions(&client, installed, None, true, VersionSort::Newest, limit).unwrap()
    };
    let (recent, truncated) = list(false, None);
    assert!(truncated);
    assert_eq!(recent.len(), 10);
    assert_eq!(recent.first().unwrap().0, "version-24");
    assert_eq!(recent.last().unwrap().0, "version-15");
    let (all, truncated) = list(false, Some(25));
    assert!(!truncated);
    assert_eq!(all.len(), 25);
    let (installed, truncated) = list(true, None);
    assert!(!truncated);
    assert_eq!(installed.len(), 25);
    let (limited, truncated) = list(false, Some(3));
    assert!(truncated);
    assert_eq!(limited.len(), 3);
}

#[test]
fn version_listing_truncation_boundary_is_based_on_matching_results() {
    let _home = Home::new();
    let versions: Vec<_> = (0..11)
        .map(|i| {
            serde_json::json!({
                "id": format!("release-{i:02}"), "type": "release",
                "releaseTime": format!("{i:02}"), "url": "https://example.com/version"
            })
        })
        .collect();
    let server = Fixture::new(HashMap::from([(
        "/mc/game/version_manifest_v2.json".into(),
        serde_json::to_vec(&serde_json::json!({"versions": versions})).unwrap(),
    )]));
    let client = Client::test(server.base.clone());
    let (ten, truncated) = list_versions(
        &client,
        false,
        Some("release-0".into()),
        true,
        VersionSort::Newest,
        None,
    )
    .unwrap();
    assert_eq!(ten.len(), 10);
    assert!(!truncated);
    let (eleven, truncated) =
        list_versions(&client, false, None, true, VersionSort::Newest, None).unwrap();
    assert_eq!(eleven.len(), 10);
    assert!(truncated);
    let (all, truncated) =
        list_versions(&client, false, None, true, VersionSort::Newest, Some(11)).unwrap();
    assert_eq!(all.len(), 11);
    assert!(!truncated);
}

#[test]
fn version_cli_nests_commands_and_validates_list_options() {
    for (args, expected_all) in [
        (vec!["craftmc", "version", "list"], false),
        (vec!["craftmc", "version", "list", "--all"], true),
    ] {
        match Cli::try_parse_from(args).unwrap().command {
            Top::Version {
                command: Version::List { all, .. },
            } => assert_eq!(all, expected_all),
            _ => panic!("expected version list"),
        }
    }
    assert!(
        Cli::try_parse_from([
            "craftmc",
            "version",
            "list",
            "--installed",
            "A",
            "--limit",
            "2"
        ])
        .is_ok()
    );
    for args in [
        vec!["craftmc", "version", "list", "--unlimited"],
        vec!["craftmc", "version", "list", "--installed", "--all"],
        vec!["craftmc", "version", "list", "--installed", "--sort", "id"],
        vec!["craftmc", "version", "list", "--release-only"],
        vec!["craftmc", "list"],
        vec!["craftmc", "install", "1.0"],
        vec!["craftmc", "uninstall", "1.0"],
        vec!["craftmc", "versions"],
        vec!["craftmc", "version", "install"],
        vec!["craftmc", "version", "uninstall"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
    assert!(matches!(
        Cli::try_parse_from(["craftmc", "version", "install", "1.0"]).unwrap().command,
        Top::Version { command: Version::Install { id } } if id == "1.0"
    ));
    assert!(matches!(
        Cli::try_parse_from(["craftmc", "version", "uninstall", "1.0"]).unwrap().command,
        Top::Version { command: Version::Uninstall { id } } if id == "1.0"
    ));
}

#[test]
fn project_cli_accepts_explicit_or_active_profile() {
    for args in [
        vec!["craftmc", "project", "add", "sodium", "iris"],
        vec![
            "craftmc",
            "project",
            "add",
            "--profile",
            "creative",
            "--optional",
            "sodium",
            "iris",
        ],
    ] {
        let explicit = args.contains(&"--profile");
        match Cli::try_parse_from(args).unwrap().command {
            Top::Project {
                command:
                    Project::Add {
                        projects,
                        optional,
                        profile,
                    },
            } => {
                assert_eq!(projects, ["sodium", "iris"]);
                assert_eq!(optional, explicit);
                assert_eq!(profile.as_deref(), explicit.then_some("creative"));
            }
            _ => panic!("expected project add"),
        }
    }
    for args in [
        vec!["craftmc", "project", "remove", "sodium"],
        vec![
            "craftmc",
            "project",
            "remove",
            "sodium",
            "--profile",
            "creative",
        ],
    ] {
        let explicit = args.contains(&"--profile");
        match Cli::try_parse_from(args).unwrap().command {
            Top::Project {
                command: Project::Remove { projects, profile },
            } => {
                assert_eq!(projects, ["sodium"]);
                assert_eq!(profile.as_deref(), explicit.then_some("creative"));
            }
            _ => panic!("expected project remove"),
        }
    }
    for args in [
        vec!["craftmc", "project", "add"],
        vec!["craftmc", "project", "remove"],
        vec!["craftmc", "project", "add", "--profile"],
        vec!["craftmc", "add", "sodium"],
        vec!["craftmc", "rm", "sodium"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn profile_and_launch_cli_accept_explicit_or_active_profile() {
    for (base, kind) in [
        (vec!["craftmc", "profile", "show"], "show"),
        (vec!["craftmc", "profile", "delete"], "delete"),
        (
            vec!["craftmc", "profile", "set-version", "1.20"],
            "set-version",
        ),
        (vec!["craftmc", "launch"], "launch"),
    ] {
        for expected in [None, Some("creative")] {
            let mut args = base.clone();
            if let Some(name) = expected {
                args.extend(["--profile", name]);
            }
            let selected = match Cli::try_parse_from(args).unwrap().command {
                Top::Profile {
                    command: Profile::Show { name },
                } if kind == "show" => name,
                Top::Profile {
                    command: Profile::Delete { name },
                } if kind == "delete" => name,
                Top::Profile {
                    command: Profile::SetVersion { name, version },
                } if kind == "set-version" => {
                    assert_eq!(version, "1.20");
                    name
                }
                Top::Launch { name, .. } if kind == "launch" => name,
                _ => panic!("unexpected command"),
            };
            assert_eq!(selected.as_deref(), expected);
        }
    }
    for args in [
        vec!["craftmc", "profile", "show", "creative"],
        vec!["craftmc", "profile", "delete", "creative"],
        vec!["craftmc", "profile", "set-version", "creative", "1.20"],
        vec!["craftmc", "profile", "fabric", "creative", "on"],
        vec!["craftmc", "launch", "creative"],
        vec!["craftmc", "profile", "show", "--profile"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn fabric_cli_accepts_on_off_and_optional_profile() {
    for (action, profile) in [("on", None), ("off", Some("creative"))] {
        let mut args = vec!["craftmc", "profile", "fabric"];
        args.push(action);
        if let Some(name) = profile {
            args.extend(["--profile", name]);
        }
        match Cli::try_parse_from(args).unwrap().command {
            Top::Profile {
                command:
                    Profile::Fabric {
                        name,
                        action: toggle,
                    },
            } => {
                assert_eq!(name.as_deref(), profile);
                assert!(matches!(
                    (action, toggle),
                    ("on", Toggle::On) | ("off", Toggle::Off)
                ));
            }
            _ => panic!("expected profile fabric"),
        }
    }
    for action in ["enable", "disable", "invalid"] {
        assert!(Cli::try_parse_from(["craftmc", "profile", "fabric", action]).is_err());
    }
}

#[test]
fn java_cli_accepts_major_versions_and_rejects_invalid_commands() {
    for (verb, expected) in [("install", 21), ("uninstall", 17)] {
        let major = expected.to_string();
        let cli = Cli::try_parse_from(["craftmc", "java", verb, &major]).unwrap();
        match cli.command {
            Top::Java {
                command: Java::Install { major },
            } if verb == "install" => assert_eq!(major, expected),
            Top::Java {
                command: Java::Uninstall { major },
            } if verb == "uninstall" => assert_eq!(major, expected),
            _ => panic!("unexpected Java command"),
        }
    }
    assert!(matches!(
        Cli::try_parse_from(["craftmc", "java", "list"])
            .unwrap()
            .command,
        Top::Java {
            command: Java::List
        }
    ));
    for args in [
        vec!["craftmc", "java"],
        vec!["craftmc", "java", "install"],
        vec!["craftmc", "java", "install", "latest"],
        vec!["craftmc", "java", "uninstall", "-1"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[cfg(windows)]
#[test]
fn windows_profile_names_reject_reserved_device_names() {
    for name in ["CON", "con", "COM1", "LPT9"] {
        assert!(profile_path(name).is_err(), "{name}");
    }
    for name in ["COM0", "Alex", "Player_1"] {
        assert!(profile_path(name).is_ok(), "{name}");
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn profile_creation_rejects_case_only_duplicate_before_install() {
    let _home = Home::new();
    save(
        "Survival",
        &ProfileData {
            version: "1.0".into(),
            username: "Alex".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let server = Fixture::new(HashMap::new());
    assert!(
        create(
            &Client::test(server.base.clone()),
            "survival",
            "missing",
            "Alex",
            false
        )
        .is_err()
    );
    assert!(server.requests.lock().unwrap().is_empty());
}

#[test]
fn profile_create_cli_accepts_positional_version_and_username_options() {
    for (option, fabric) in [("--username", false), ("-u", true)] {
        let mut args = vec![
            "craftmc", "profile", "create", "survival", "1.0", option, "Alex",
        ];
        if fabric {
            args.push("--fabric");
        }
        let cli = Cli::try_parse_from(args).unwrap();
        match cli.command {
            Top::Profile {
                command:
                    Profile::Create {
                        name,
                        version,
                        username,
                        fabric: enabled,
                    },
            } => {
                assert_eq!(
                    (name.as_str(), version.as_str(), username.as_str(), enabled),
                    ("survival", "1.0", "Alex", fabric)
                );
            }
            _ => panic!("expected profile create"),
        }
    }
    assert!(
        Cli::try_parse_from([
            "craftmc",
            "profile",
            "create",
            "survival",
            "--username",
            "Alex"
        ])
        .is_err()
    );
    assert!(Cli::try_parse_from(["craftmc", "profile", "create", "survival", "1.0"]).is_err());
    assert!(
        Cli::try_parse_from([
            "craftmc",
            "profile",
            "create",
            "survival",
            "--version",
            "1.0",
            "-u",
            "Alex"
        ])
        .is_err()
    );
}

#[test]
fn download_concurrency_override_validates_bounds() {
    use std::ffi::OsStr;
    assert_eq!(download_concurrency(None).unwrap(), 16);
    for value in ["1", "16", "128"] {
        assert_eq!(
            download_concurrency(Some(OsStr::new(value))).unwrap(),
            value.parse::<usize>().unwrap()
        );
    }
    for value in ["", "0", "129", "-1", "abc", "99999999999999999999999999999"] {
        assert!(download_concurrency(Some(OsStr::new(value))).is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        assert!(download_concurrency(Some(OsStr::from_bytes(b"\xff"))).is_err());
    }
}

#[test]
fn download_progress_streams_before_completion() {
    let home = Home::new();
    // The server withholds the last chunk until the observer has inspected progress.
    // Exercise declared size, HTTP length fallback, and an unknown chunked total.
    for (index, declared, chunked, aggregate) in [
        (0, Some(8192), false, false),
        (1, None, false, false),
        (2, None, true, false),
        (3, Some(8192), true, true),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
        let (release, resume) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 8192];
            stream.read(&mut request).unwrap();
            if chunked {
                stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1000\r\n").unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
            stream.write_all(&[b'x'; 4096]).unwrap();
            if chunked {
                stream.write_all(b"\r\n").unwrap();
            }
            stream.flush().unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
            if chunked {
                stream.write_all(b"1000\r\n").unwrap();
            }
            stream.write_all(&[b'x'; 4096]).unwrap();
            if chunked {
                stream.write_all(b"\r\n0\r\n\r\n").unwrap();
            }
        });
        let mut progress = InstallProgress::new("stream").unwrap();
        progress.plan([if aggregate { Some(8192) } else { declared }]);
        let observer = progress.observer();
        let observer = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while observer.snapshot().network < 4096 && std::time::Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            let stats = observer.snapshot();
            let snapshot = (stats.network, stats.total, stats.completed);
            release.send(()).unwrap();
            snapshot
        });
        let path = home.dir.join(format!("stream-{index}"));
        download_with_progress(
            &client,
            "https://piston-meta.mojang.com/slow",
            &path,
            Some(&sha(&[b'x'; 8192])),
            declared,
            "streamed artifact",
            Some(&mut progress),
        )
        .unwrap();
        let (position, length, completed_before_eof) = observer.join().unwrap();
        assert_eq!(completed_before_eof, 0);
        server.join().unwrap();
        assert_eq!(
            position, 4096,
            "progress must advance before the last chunk arrives"
        );
        assert_eq!(
            length,
            if chunked && !aggregate {
                None
            } else {
                Some(8192)
            }
        );
        let stats = progress.observer().snapshot();
        assert_eq!(stats.network, 8192);
        assert_eq!(stats.completed, 1);
        assert_eq!(stats.cached, 0);
        assert_eq!(fs::read(path).unwrap(), [b'x'; 8192]);
    }
}

#[test]
fn download_progress_counts_indexed_cache_without_network() {
    let home = Home::new();
    let client = Client::test("http://127.0.0.1:0".into());
    let mut progress = InstallProgress::new("cached").unwrap();
    progress.plan([Some(6), Some(6)]);
    for (name, size) in [("first.jar", Some(6)), ("second.jar", Some(6))] {
        let path = home.dir.join(name);
        fs::write(&path, b"cached").unwrap();
        graph()
            .unwrap()
            .transaction(|tx| tx.upsert_node(&file_key(&path), Some(&path)))
            .unwrap();
        download_with_progress(
            &client,
            "unused",
            &path,
            Some(&sha(b"cached")),
            size,
            name,
            Some(&mut progress),
        )
        .unwrap();
    }
    let stats = progress.observer().snapshot();
    assert_eq!(stats.processed, 12);
    assert_eq!(stats.network, 0);
    assert_eq!(stats.completed, 2);
    assert_eq!(stats.cached, 2);
    assert_eq!(stats.total, Some(12));
}

#[test]
fn download_progress_integrity_failure_removes_partial_and_stops_on_drop() {
    let home = Home::new();
    let server = Fixture::new(HashMap::from([("/bad".into(), b"bad".to_vec())]));
    let path = home.dir.join("bad.jar");
    let mut progress = InstallProgress::new("bad").unwrap();
    progress.plan([Some(3)]);
    let observer = progress.observer();
    assert!(
        download_with_progress(
            &Client::test(server.base.clone()),
            "https://piston-meta.mojang.com/bad",
            &path,
            Some(&sha(b"good")),
            Some(3),
            "bad.jar",
            Some(&mut progress)
        )
        .is_err()
    );
    assert!(!path.exists());
    assert!(fs::read_dir(&home.dir).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("bad.tmp-")
    }));
    drop(progress);
    let stats = observer.snapshot();
    assert!(stats.stopped);
    assert!(!stats.success);
    assert_eq!(stats.completed, 0);
}

struct Home {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
    previous_data_home: Option<std::ffi::OsString>,
    previous_test_home: Option<std::ffi::OsString>,
    previous_test_data: Option<std::ffi::OsString>,
    #[cfg(unix)]
    previous_path: Option<std::ffi::OsString>,
    #[cfg(windows)]
    previous_system_java: Option<std::ffi::OsString>,
    dir: PathBuf,
}
impl Home {
    fn new() -> Self {
        let lock = ENV_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "icraft-fixture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let previous = std::env::var_os("HOME");
        let previous_data_home = std::env::var_os("XDG_DATA_HOME");
        let previous_test_home = std::env::var_os("CRAFTMC_TEST_HOME");
        let previous_test_data = std::env::var_os("CRAFTMC_TEST_DATA_DIR");
        #[cfg(unix)]
        let previous_path = {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.join("bin");
            fs::create_dir_all(&bin).unwrap();
            let java = bin.join("java");
            fs::write(&java, "#!/bin/sh\necho 'openjdk version \"21.0.1\"' >&2\n").unwrap();
            fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
            let previous = std::env::var_os("PATH");
            unsafe { std::env::set_var("PATH", &bin) };
            previous
        };
        #[cfg(windows)]
        let previous_system_java = {
            let previous = std::env::var_os("CRAFTMC_TEST_SYSTEM_JAVA_MAJOR");
            unsafe { std::env::set_var("CRAFTMC_TEST_SYSTEM_JAVA_MAJOR", "21") };
            previous
        };
        // The test-only lock serializes all environment-mutating fixture tests.
        unsafe {
            std::env::set_var("HOME", &dir);
            std::env::set_var("XDG_DATA_HOME", dir.join("data"));
            std::env::set_var("CRAFTMC_TEST_HOME", &dir);
            std::env::set_var("CRAFTMC_TEST_DATA_DIR", dir.join("data"));
        }
        Self {
            _lock: lock,
            previous,
            previous_data_home,
            previous_test_home,
            previous_test_data,
            #[cfg(unix)]
            previous_path,
            #[cfg(windows)]
            previous_system_java,
            dir,
        }
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        if let Some(value) = self.previous.take() {
            unsafe { std::env::set_var("HOME", value) };
        } else {
            unsafe { std::env::remove_var("HOME") };
        }
        if let Some(value) = self.previous_data_home.take() {
            unsafe { std::env::set_var("XDG_DATA_HOME", value) };
        } else {
            unsafe { std::env::remove_var("XDG_DATA_HOME") };
        }
        for (key, value) in [
            ("CRAFTMC_TEST_HOME", self.previous_test_home.take()),
            ("CRAFTMC_TEST_DATA_DIR", self.previous_test_data.take()),
        ] {
            unsafe {
                if let Some(value) = value {
                    std::env::set_var(key, value);
                } else {
                    std::env::remove_var(key);
                }
            }
        }
        #[cfg(unix)]
        unsafe {
            if let Some(value) = self.previous_path.take() {
                std::env::set_var("PATH", value);
            } else {
                std::env::remove_var("PATH");
            }
        }
        #[cfg(windows)]
        unsafe {
            if let Some(value) = self.previous_system_java.take() {
                std::env::set_var("CRAFTMC_TEST_SYSTEM_JAVA_MAJOR", value);
            } else {
                std::env::remove_var("CRAFTMC_TEST_SYSTEM_JAVA_MAJOR");
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn database_uses_persistent_user_data_directory() {
    let home = Home::new();
    unsafe { std::env::remove_var("CRAFTMC_TEST_DATA_DIR") };
    let custom = home.dir.join("custom-data");
    unsafe { std::env::set_var("XDG_DATA_HOME", &custom) };
    drop(graph().unwrap());
    assert!(custom.join("craftmc/index.sqlite").exists());
    assert!(!root().unwrap().join("index.sqlite").exists());

    unsafe { std::env::remove_var("XDG_DATA_HOME") };
    drop(graph().unwrap());
    assert!(home.dir.join(".local/share/craftmc/index.sqlite").exists());
}

struct Fixture {
    base: String,
    requests: Arc<Mutex<HashMap<String, usize>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn new(routes: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Arc::new(routes);
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let counts = requests.clone();
        let (r, s) = (routes.clone(), stop.clone());
        let thread = thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                        let mut request = [0u8; 8192];
                        let n = stream.read(&mut request).unwrap_or(0);
                        let line = String::from_utf8_lossy(&request[..n]);
                        let path = line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .split('?')
                            .next()
                            .unwrap_or("/");
                        *counts.lock().unwrap().entry(path.to_owned()).or_default() += 1;
                        let body = r.get(path).cloned();
                        let (status, bytes) =
                            body.map_or(("404 Not Found", b"missing".to_vec()), |b| ("200 OK", b));
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(&bytes);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base,
            requests,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn java_fixture_archive() -> Vec<u8> {
    if cfg!(windows) {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("jre/bin/java.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"fixture java").unwrap();
        zip.finish().unwrap().into_inner()
    } else {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(12);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "jre/bin/java", &b"fixture java"[..])
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }
}

#[test]
fn java_install_reuses_promotes_and_retains_shared_runtime() {
    let _home = Home::new();
    let archive = java_fixture_archive();
    let checksum = hex::encode(sha2::Sha256::digest(&archive));
    let metadata = serde_json::to_vec(&serde_json::json!([{"binary":{"package":{
        "link":"https://github.com/runtime", "checksum":checksum, "size":archive.len()
    }}}]))
    .unwrap();
    let fixture = Fixture::new(HashMap::from([
        ("/v3/assets/latest/21/hotspot".into(), metadata),
        ("/runtime".into(), archive),
    ]));
    let client = Client::test(fixture.base.clone());
    let executable = install_java(&client, 21, false).unwrap();
    assert_eq!(fs::read(&executable).unwrap(), b"fixture java");
    fs::remove_file(&executable).unwrap();
    repair(&client).unwrap();
    assert_eq!(fs::read(&executable).unwrap(), b"fixture java");
    graph()
        .unwrap()
        .transaction(|tx| {
            tx.upsert_node(&version_key("fixture"), None)?;
            tx.replace_dependencies(&version_key("fixture"), &[java_key(21)])?;
            tx.set_root("manual:version:fixture", &version_key("fixture"), true)
        })
        .unwrap();
    assert_eq!(list_java().unwrap(), vec![(21, false)]);
    assert_eq!(install_java(&client, 21, true).unwrap(), executable);
    assert_eq!(list_java().unwrap(), vec![(21, true)]);
    assert_eq!(
        *fixture.requests.lock().unwrap().get("/runtime").unwrap(),
        1
    );
    uninstall_java(21).unwrap();
    assert_eq!(list_java().unwrap(), vec![(21, false)]);
    assert!(executable.exists());
    assert!(uninstall_java(21).is_err());
    graph()
        .unwrap()
        .transaction(|tx| {
            tx.remove_root("manual:version:fixture")?;
            collect_orphans(tx)
        })
        .unwrap();
    assert!(list_java().unwrap().is_empty());
    assert!(!executable.exists());
}

#[cfg(any(unix, windows))]
#[test]
fn minecraft_install_prefers_suitable_system_java_and_tracks_automatic_fallback() {
    for system_major in [Some(21), Some(25), Some(17), None] {
        let home = Home::new();
        #[cfg(unix)]
        {
            let java = home.dir.join("bin/java");
            if let Some(major) = system_major {
                fs::write(
                    &java,
                    format!("#!/bin/sh\necho 'openjdk version \"{major}.0.1\"' >&2\n"),
                )
                .unwrap();
            } else {
                fs::remove_file(java).unwrap();
            }
        }
        #[cfg(windows)]
        unsafe {
            std::env::set_var(
                "CRAFTMC_TEST_SYSTEM_JAVA_MAJOR",
                system_major.map_or_else(|| "missing".to_owned(), |v| v.to_string()),
            );
        }
        let jar = b"fixture-client";
        let metadata = serde_json::to_vec(&serde_json::json!({
            "id": "1.0", "libraries": [], "javaVersion": {"majorVersion": 21},
            "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
                "sha1": sha(jar), "size": jar.len()}}
        }))
        .unwrap();
        let archive = java_fixture_archive();
        let java_metadata = serde_json::to_vec(&serde_json::json!([{"binary":{"package":{
            "link":"https://github.com/runtime", "checksum":hex::encode(sha2::Sha256::digest(&archive)),
            "size":archive.len()
        }}}])).unwrap();
        let fixture = Fixture::new(HashMap::from([
            (
                "/mc/game/version_manifest_v2.json".into(),
                fixture_manifest(&metadata),
            ),
            ("/version.json".into(), metadata),
            ("/client.jar".into(), jar.to_vec()),
            ("/v3/assets/latest/21/hotspot".into(), java_metadata),
            ("/runtime".into(), archive),
        ]));
        let client = Client::test(fixture.base.clone());
        install(&client, "1.0").unwrap();
        let selected = java::select_java(&client, 21, "1.0").unwrap();
        let fallback = system_major.is_none_or(|major| major < 21);
        let deps = graph()
            .unwrap()
            .transaction(|tx| tx.dependencies(&version_key("1.0")))
            .unwrap();
        assert_eq!(
            deps.iter().filter(|key| *key == &java_key(21)).count(),
            usize::from(fallback)
        );
        assert_eq!(
            list_java().unwrap(),
            if fallback { vec![(21, false)] } else { vec![] }
        );
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(
            requests
                .get("/v3/assets/latest/21/hotspot")
                .copied()
                .unwrap_or(0),
            usize::from(fallback)
        );
        assert_eq!(
            requests.get("/runtime").copied().unwrap_or(0),
            usize::from(fallback)
        );
        drop(requests);
        if fallback {
            assert_eq!(fs::read(&selected).unwrap(), b"fixture java");
            graph()
                .unwrap()
                .transaction(|tx| {
                    tx.remove_root("manual:version:1.0")?;
                    collect_orphans(tx)
                })
                .unwrap();
            assert!(list_java().unwrap().is_empty());
            assert!(!selected.exists());
        } else {
            #[cfg(unix)]
            assert_eq!(selected, PathBuf::from("java"));
            #[cfg(windows)]
            assert_eq!(selected, PathBuf::from("fixture-java"));
        }
    }
}

#[test]
fn java_install_rejects_bad_archive_checksum_without_indexing() {
    let _home = Home::new();
    let archive = java_fixture_archive();
    let metadata = serde_json::to_vec(&serde_json::json!([{"binary":{"package":{
        "link":"https://github.com/runtime", "checksum":"0".repeat(64), "size":archive.len()
    }}}]))
    .unwrap();
    let fixture = Fixture::new(HashMap::from([
        ("/v3/assets/latest/21/hotspot".into(), metadata),
        ("/runtime".into(), archive),
    ]));
    assert!(install_java(&Client::test(fixture.base.clone()), 21, true).is_err());
    assert!(list_java().unwrap().is_empty());
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}
fn fixture_manifest(meta: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"versions":[
        {"id":"1.0","type":"release","url":"https://piston-meta.mojang.com/version.json","sha1":sha(meta),"size":meta.len()},
        {"id":"snap","type":"snapshot","url":"https://piston-meta.mojang.com/version.json"}
    ]})).unwrap()
}

fn dependency_fixture_version(id: &str, dependencies: Value) -> Value {
    let bytes = id.as_bytes();
    serde_json::json!({
        "id": format!("{id}-v"), "project_id": id, "version_type": "release",
        "game_versions": ["1.0"], "loaders": ["fabric"], "dependencies": dependencies,
        "files": [{"primary": true, "filename": format!("{id}.jar"),
            "url": format!("https://api.modrinth.com/{id}.jar"),
            "size": bytes.len(), "hashes": {"sha1": sha(bytes)}}]
    })
}

fn dependency_fixture(routes: Vec<(&str, Value)>) -> Fixture {
    let mut entries = HashMap::new();
    for (id, version) in routes {
        entries.insert(
            format!("/v2/project/{id}"),
            serde_json::to_vec(&serde_json::json!({
                "id": id, "slug": id, "project_type": "mod"
            }))
            .unwrap(),
        );
        entries.insert(
            format!("/v2/project/{id}/version"),
            serde_json::to_vec(&vec![version.clone()]).unwrap(),
        );
        entries.insert(
            format!("/v2/version/{id}-v"),
            serde_json::to_vec(&version).unwrap(),
        );
        entries.insert(format!("/{id}.jar"), id.as_bytes().to_vec());
    }
    Fixture::new(entries)
}

fn dependency_profile(name: &str) {
    save(
        name,
        &ProfileData {
            version: "1.0".into(),
            username: "Alex".into(),
            fabric: true,
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn managed_project_files_are_hardlinks_to_store() {
    let _home = Home::new();
    let store = root().unwrap().join("store/modrinth/file.jar");
    let managed = profile_path("one").unwrap().join("game/mods/file.jar");
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::create_dir_all(managed.parent().unwrap()).unwrap();
    fs::write(&store, b"fixture").unwrap();

    create_managed_file(&store, &managed).unwrap();
    assert!(managed_file_matches(&managed, &store, &sha(b"fixture")).unwrap());
    #[cfg(unix)]
    {
        let symlink = managed.with_file_name("symlink.jar");
        std::os::unix::fs::symlink(&store, &symlink).unwrap();
        assert!(!managed_file_matches(&symlink, &store, &sha(b"fixture")).unwrap());
    }
    fs::write(&managed, b"updated through hardlink").unwrap();
    assert_eq!(fs::read(&store).unwrap(), b"updated through hardlink");
}

#[cfg(windows)]
#[test]
fn managed_project_copies_match_store_hash() {
    let _home = Home::new();
    let store = root().unwrap().join("store/modrinth/file.jar");
    let managed = profile_path("one").unwrap().join("game/mods/file.jar");
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::create_dir_all(managed.parent().unwrap()).unwrap();
    fs::write(&store, b"fixture").unwrap();
    fs::copy(&store, &managed).unwrap();

    assert!(managed_file_matches(&managed, &store, &sha(b"fixture")).unwrap());
    fs::write(&managed, b"modified").unwrap();
    assert!(!managed_file_matches(&managed, &store, &sha(b"fixture")).unwrap());
}

#[test]
fn repair_relinks_valid_managed_files_to_repaired_store() {
    let _home = Home::new();
    dependency_profile("one");
    let project = ManagedProject {
        id: "fixture".into(),
        slug: "fixture".into(),
        category: "mod".into(),
        filename: "fixture.jar".into(),
        sha1: sha(b"fixture"),
        version_id: None,
    };
    save_managed("one", &[project.clone()]).unwrap();
    let (link, store) = managed_paths("one", &project).unwrap();
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    fs::write(&store, b"fixture").unwrap();
    create_managed_file(&store, &link).unwrap();

    fs::remove_file(&store).unwrap();
    fs::write(&store, b"fixture").unwrap();
    repair_profiles().unwrap();

    assert!(managed_file_matches(&link, &store, &project.sha1).unwrap());
}

#[test]
fn modrinth_dependencies_are_recursive_reused_and_cycle_safe() {
    let _home = Home::new();
    dependency_profile("one");
    let dep = |id: &str| serde_json::json!({"dependency_type":"required", "project_id":id, "version_id":format!("{id}-v")});
    let server = dependency_fixture(vec![
        (
            "a",
            dependency_fixture_version("a", serde_json::json!([dep("b"), dep("c")])),
        ),
        (
            "b",
            dependency_fixture_version("b", serde_json::json!([dep("c")])),
        ),
        (
            "c",
            dependency_fixture_version("c", serde_json::json!([dep("a")])),
        ),
        (
            "d",
            dependency_fixture_version("d", serde_json::json!([dep("c")])),
        ),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "one", "a", false).unwrap();
    add_project(&client, "one", "d", false).unwrap();
    let projects = managed_projects("one").unwrap();
    assert_eq!(projects.len(), 4);
    for id in ["a", "b", "c", "d"] {
        assert_eq!(
            fs::read(
                profile_path("one")
                    .unwrap()
                    .join(format!("game/mods/{id}.jar"))
            )
            .unwrap(),
            id.as_bytes()
        );
        assert_eq!(
            server.requests.lock().unwrap().get(&format!("/{id}.jar")),
            Some(&1)
        );
    }
}

#[test]
fn shared_version_and_fabric_files_remain_until_last_reference() {
    let _home = Home::new();
    let store = root().unwrap().join("store");
    let shared = store.join("libraries/shared.jar");
    let first = store.join("versions/one/one.jar");
    let second = store.join("versions/two/two.jar");
    let fabric = store.join("fabric/one.json");
    for path in [&shared, &first, &second, &fabric] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"fixture").unwrap();
    }
    graph()
        .unwrap()
        .transaction(|tx| {
            register_files(tx, &version_key("one"), &[shared.clone(), first.clone()])?;
            register_files(tx, &version_key("two"), &[shared.clone(), second.clone()])?;
            register_files(tx, &fabric_key("one"), &[shared.clone(), fabric.clone()])?;
            tx.set_root("manual:version:one", &version_key("one"), true)?;
            tx.set_root("manual:version:two", &version_key("two"), true)?;
            tx.set_root("profile:p:fabric", &fabric_key("one"), false)?;
            tx.remove_root("manual:version:one")?;
            collect_orphans(tx)
        })
        .unwrap();
    assert!(!first.exists());
    assert!(shared.exists());
    graph()
        .unwrap()
        .transaction(|tx| {
            tx.remove_root("manual:version:two")?;
            collect_orphans(tx)
        })
        .unwrap();
    assert!(!second.exists());
    assert!(shared.exists());
    graph()
        .unwrap()
        .transaction(|tx| {
            tx.remove_root("profile:p:fabric")?;
            collect_orphans(tx)
        })
        .unwrap();
    assert!(!shared.exists());
    assert!(!fabric.exists());
}

#[test]
fn removing_roots_preserves_shared_and_manual_dependencies() {
    let _home = Home::new();
    dependency_profile("one");
    dependency_profile("two");
    let dependency = serde_json::json!([{ "dependency_type": "required", "project_id": "b", "version_id": "b-v" }]);
    let server = dependency_fixture(vec![
        ("a", dependency_fixture_version("a", dependency.clone())),
        ("c", dependency_fixture_version("c", dependency)),
        ("b", dependency_fixture_version("b", serde_json::json!([]))),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "one", "a", false).unwrap();
    add_project(&client, "one", "c", false).unwrap();
    add_project(&client, "two", "a", false).unwrap();
    add_project(&client, "one", "b", false).unwrap();
    remove_project("one", "a").unwrap();
    remove_project("one", "c").unwrap();
    assert_eq!(
        fs::read(profile_path("one").unwrap().join("game/mods/b.jar")).unwrap(),
        b"b"
    );
    remove_project("one", "b").unwrap();
    assert!(
        !profile_path("one")
            .unwrap()
            .join("game/mods/b.jar")
            .exists()
    );
    assert_eq!(
        fs::read(profile_path("two").unwrap().join("game/mods/b.jar")).unwrap(),
        b"b"
    );
    remove_project("two", "a").unwrap();
    assert!(
        !root()
            .unwrap()
            .join("store/modrinth")
            .join(sha(b"b"))
            .exists()
    );
    assert!(managed_projects("two").unwrap().is_empty());
}

#[test]
fn modrinth_optional_dependencies_are_opt_in_and_recursive() {
    let _home = Home::new();
    dependency_profile("default");
    dependency_profile("optional");
    let server = dependency_fixture(vec![
        (
            "a",
            dependency_fixture_version(
                "a",
                serde_json::json!([
                    {"dependency_type":"required", "project_id":"b", "version_id":"b-v"},
                    {"dependency_type":"optional", "project_id":"c", "version_id":"c-v"},
                    {"dependency_type":"incompatible", "project_id":"absent"}
                ]),
            ),
        ),
        (
            "b",
            dependency_fixture_version(
                "b",
                serde_json::json!([
                    {"dependency_type":"optional", "project_id":"d", "version_id":"d-v"}
                ]),
            ),
        ),
        (
            "c",
            dependency_fixture_version(
                "c",
                serde_json::json!([
                    {"dependency_type":"required", "project_id":"e", "version_id":"e-v"},
                    {"dependency_type":"optional", "version_id":"d-v"}
                ]),
            ),
        ),
        (
            "d",
            dependency_fixture_version(
                "d",
                serde_json::json!([
                    {"dependency_type":"optional", "project_id":"a", "version_id":"a-v"}
                ]),
            ),
        ),
        ("e", dependency_fixture_version("e", serde_json::json!([]))),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "default", "a", false).unwrap();
    let mut ids: Vec<_> = managed_projects("default")
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["a", "b"]);

    add_project(&client, "optional", "a", true).unwrap();
    let mut ids: Vec<_> = managed_projects("optional")
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["a", "b", "c", "d", "e"]);
    for id in ["a", "b", "c", "d", "e"] {
        assert_eq!(
            fs::read(
                profile_path("optional")
                    .unwrap()
                    .join(format!("game/mods/{id}.jar"))
            )
            .unwrap(),
            id.as_bytes()
        );
        assert_eq!(
            server.requests.lock().unwrap().get(&format!("/{id}.jar")),
            Some(&1)
        );
    }
}

#[test]
fn modrinth_optional_dependency_conflicts_roll_back() {
    let _home = Home::new();
    dependency_profile("one");
    let server = dependency_fixture(vec![
        ("b", dependency_fixture_version("b", serde_json::json!([]))),
        (
            "a",
            dependency_fixture_version(
                "a",
                serde_json::json!([
                    {"dependency_type":"optional", "project_id":"b", "version_id":"b-v"},
                    {"dependency_type":"optional", "project_id":"b", "version_id":"other-v"}
                ]),
            ),
        ),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "one", "b", false).unwrap();
    assert!(add_project(&client, "one", "a", true).is_err());
    let projects = managed_projects("one").unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "b");
    let mods = profile_path("one").unwrap().join("game/mods");
    assert_eq!(fs::read(mods.join("b.jar")).unwrap(), b"b");
    assert!(!mods.join("a.jar").exists());
}

#[test]
fn modrinth_explicit_add_trusts_indexed_automatic_dependency() {
    let _home = Home::new();
    dependency_profile("one");
    let server = dependency_fixture(vec![
        (
            "iris",
            dependency_fixture_version(
                "iris",
                serde_json::json!([
                    {"dependency_type":"required", "project_id":"sodium", "version_id":"sodium-v"}
                ]),
            ),
        ),
        (
            "sodium",
            dependency_fixture_version("sodium", serde_json::json!([])),
        ),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "one", "iris", false).unwrap();
    add_project(&client, "one", "sodium", false).unwrap();
    assert_eq!(managed_projects("one").unwrap().len(), 2);
    assert_eq!(server.requests.lock().unwrap().get("/sodium.jar"), Some(&1));

    let store = root().unwrap().join("store/modrinth").join(sha(b"sodium"));
    fs::write(&store, b"corrupt").unwrap();
    add_project(&client, "one", "iris", false).unwrap();
    assert_eq!(fs::read(&store).unwrap(), b"corrupt");
    fs::write(&store, b"sodium").unwrap();
    fs::remove_file(&store).unwrap();
    add_project(&client, "one", "sodium", false).unwrap();
    assert!(!store.exists());
    assert_eq!(server.requests.lock().unwrap().get("/sodium.jar"), Some(&1));
    assert_eq!(managed_projects("one").unwrap().len(), 2);
}

#[test]
fn modrinth_dependency_failures_preserve_existing_files() {
    let _home = Home::new();
    dependency_profile("one");
    let required = |id: &str, version: &str| serde_json::json!({"dependency_type":"required", "project_id":id, "version_id":version});
    let mut incompatible = dependency_fixture_version("b", serde_json::json!([]));
    incompatible["loaders"] = serde_json::json!(["forge"]);
    let server = dependency_fixture(vec![
        (
            "a",
            dependency_fixture_version("a", serde_json::json!([required("b", "b-v")])),
        ),
        ("b", incompatible),
        (
            "missing",
            dependency_fixture_version(
                "missing",
                serde_json::json!([required("absent", "absent-v")]),
            ),
        ),
        (
            "conflict",
            dependency_fixture_version(
                "conflict",
                serde_json::json!([required("c", "c-v"), required("c", "other-v")]),
            ),
        ),
        ("c", dependency_fixture_version("c", serde_json::json!([]))),
    ]);
    let client = Client::test(server.base.clone());
    let mods = profile_path("one").unwrap().join("game/mods");
    fs::create_dir_all(&mods).unwrap();
    fs::write(mods.join("unrelated.jar"), b"keep").unwrap();
    for query in ["a", "missing", "conflict"] {
        assert!(
            add_project(&client, "one", query, false).is_err(),
            "{query}"
        );
        assert!(managed_projects("one").unwrap().is_empty());
        assert_eq!(fs::read(mods.join("unrelated.jar")).unwrap(), b"keep");
        assert!(!mods.join(format!("{query}.jar")).exists());
    }
}

#[test]
fn modrinth_existing_dependency_conflict_does_not_replace_it() {
    let _home = Home::new();
    dependency_profile("one");
    let server = dependency_fixture(vec![
        ("b", dependency_fixture_version("b", serde_json::json!([]))),
        (
            "a",
            dependency_fixture_version(
                "a",
                serde_json::json!([
                    {"dependency_type":"required", "project_id":"b", "version_id":"other-v"}
                ]),
            ),
        ),
    ]);
    let client = Client::test(server.base.clone());
    add_project(&client, "one", "b", false).unwrap();
    assert!(add_project(&client, "one", "a", false).is_err());
    let projects = managed_projects("one").unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "b");
    assert_eq!(
        fs::read(profile_path("one").unwrap().join("game/mods/b.jar")).unwrap(),
        b"b"
    );
}

#[test]
fn modrinth_projects_are_verified_shared_and_isolated() {
    let _home = Home::new();
    let jar = b"shared mod";
    let metadata = serde_json::to_vec(
        &serde_json::json!({"id":"abc123", "slug":"sodium", "project_type":"mod"}),
    )
    .unwrap();
    let versions = serde_json::to_vec(&serde_json::json!([{
        "version_type":"release", "game_versions":["1.0"], "loaders":["fabric"],
        "files":[{"primary":true,"filename":"sodium.jar", "url":"https://api.modrinth.com/file.jar", "size":jar.len(), "hashes":{"sha1":sha(jar)}}]
    }])).unwrap();
    let server = Fixture::new(HashMap::from([
        ("/v2/project/sodium".into(), metadata),
        ("/v2/project/abc123/version".into(), versions),
        ("/file.jar".into(), jar.to_vec()),
    ]));
    let client = Client::test(server.base.clone());
    for name in ["one", "two"] {
        save(
            name,
            &ProfileData {
                version: "1.0".into(),
                username: "Alex".into(),
                fabric: true,
                ..Default::default()
            },
        )
        .unwrap();
        add_project(&client, name, "sodium", false).unwrap();
    }
    assert_eq!(server.requests.lock().unwrap().get("/file.jar"), Some(&1));
    let one = profile_path("one").unwrap().join("game/mods/sodium.jar");
    let two = profile_path("two").unwrap().join("game/mods/sodium.jar");
    assert_eq!(fs::read(&one).unwrap(), jar);
    add_project(&client, "one", "sodium", false).unwrap();
    fs::remove_file(&one).unwrap();
    fs::write(&one, b"user file").unwrap();
    assert!(remove_project("one", "sodium").is_err());
    assert_eq!(fs::read(&one).unwrap(), b"user file");
    remove_project("two", "abc123").unwrap();
    assert!(!two.exists());
    assert!(
        root()
            .unwrap()
            .join("store/modrinth")
            .join(sha(jar))
            .exists()
    );
}

#[test]
fn modrinth_rejects_unverified_and_incompatible_content() {
    let _home = Home::new();
    save(
        "one",
        &ProfileData {
            version: "1.0".into(),
            username: "Alex".into(),
            fabric: true,
            ..Default::default()
        },
    )
    .unwrap();
    let metadata = serde_json::to_vec(
        &serde_json::json!({"id":"abc123", "slug":"example", "project_type":"mod"}),
    )
    .unwrap();
    let versions = serde_json::to_vec(&serde_json::json!([{
        "version_type":"release", "game_versions":["1.0"], "loaders":["fabric"],
        "files":[{"filename":"example.jar", "url":"https://api.modrinth.com/file.jar", "hashes":{"sha1":sha(b"different")}}]
    }])).unwrap();
    let server = Fixture::new(HashMap::from([
        ("/v2/project/example".into(), metadata),
        ("/v2/project/abc123/version".into(), versions),
        ("/file.jar".into(), b"actual".to_vec()),
    ]));
    assert!(add_project(&Client::test(server.base.clone()), "one", "example", false).is_err());
    assert!(managed_projects("one").unwrap().is_empty());
    assert!(
        !profile_path("one")
            .unwrap()
            .join("game/mods/example.jar")
            .exists()
    );
}

#[test]
fn profile_show_lists_only_installed_managed_projects() {
    let _home = Home::new();
    let profile = ProfileData {
        version: "1.0".into(),
        username: "Alex".into(),
        fabric: true,
    };
    save("one", &profile).unwrap();
    save(
        "two",
        &ProfileData {
            version: "2.0".into(),
            username: "Alex".into(),
            fabric: false,
        },
    )
    .unwrap();
    set_active_profile("one").unwrap();
    let list = profile_list().unwrap();
    assert!(list.contains("one (active)  Minecraft 1.0  Fabric"));
    assert!(list.contains("two  Minecraft 2.0  Vanilla"));
    assert!(profile_show("two").unwrap().contains("Active profile: one"));
    let empty_output = profile_show("one").unwrap();
    assert!(empty_output.contains("Profile: one (active)"));
    assert!(empty_output.contains("Minecraft version: 1.0"));
    assert!(empty_output.contains("Username: Alex"));
    assert!(empty_output.contains("Fabric: enabled"));
    assert!(empty_output.contains("Installed Modrinth assets\n  None"));

    let projects = [
        ManagedProject {
            id: "iris-id".into(),
            slug: "iris".into(),
            category: "mod".into(),
            filename: "iris.jar".into(),
            sha1: "0".repeat(40),
            version_id: None,
        },
        ManagedProject {
            id: "sodium-id".into(),
            slug: "sodium".into(),
            category: "mod".into(),
            filename: "sodium.jar".into(),
            sha1: "1".repeat(40),
            version_id: None,
        },
    ];
    save_managed("one", &projects).unwrap();
    graph()
        .unwrap()
        .transaction(|tx| {
            let key = project_key("one", "iris-id");
            let dependency = project_key("one", "sodium-id");
            tx.upsert_node(&key, None)?;
            tx.upsert_node(&dependency, None)?;
            tx.replace_dependencies(&key, &[dependency])?;
            tx.set_root(&project_root("one", "iris-id"), &key, true)
        })
        .unwrap();
    let output = profile_show("one").unwrap();
    assert!(output.contains("  ├── iris  manual\n  │   └── sodium  automatic"));
    assert!(!output.contains("{\"version\""));
}

#[test]
fn profile_show_renders_shared_dependencies_cycles_and_disconnected_projects() {
    let _home = Home::new();
    dependency_profile("one");
    let projects: Vec<_> = ["a", "b", "c", "d", "orphan"]
        .into_iter()
        .map(|id| ManagedProject {
            id: id.into(),
            slug: id.into(),
            category: "mod".into(),
            filename: format!("{id}.jar"),
            sha1: "0".repeat(40),
            version_id: None,
        })
        .collect();
    save_managed("one", &projects).unwrap();
    graph()
        .unwrap()
        .transaction(|tx| {
            for project in &projects {
                tx.upsert_node(&project_key("one", &project.id), None)?;
            }
            for (parent, children) in [
                ("a", vec!["b"]),
                ("b", vec!["c"]),
                ("c", vec!["a"]),
                ("d", vec!["b"]),
            ] {
                tx.replace_dependencies(
                    &project_key("one", parent),
                    &children
                        .into_iter()
                        .map(|id| project_key("one", id))
                        .collect::<Vec<_>>(),
                )?;
            }
            for id in ["a", "d"] {
                tx.set_root(&project_root("one", id), &project_key("one", id), true)?;
            }
            Ok(())
        })
        .unwrap();
    let output = profile_show("one").unwrap();
    assert!(
        output.contains(
            "  ├── a  manual\n  │   └── b  automatic\n  │       └── c  automatic\n  │           └── a  manual (cycle)"
        ),
        "{output}"
    );
    assert!(
        output.contains("  ├── d  manual\n  │   └── b  automatic\n  │       └── ..."),
        "{output}"
    );
    assert!(output.contains("  └── orphan  automatic"), "{output}");
}

#[test]
fn first_created_profile_becomes_active_without_overriding_later_choices() {
    let _home = Home::new();
    graph()
        .unwrap()
        .transaction(|tx| tx.upsert_node(&version_key("1.0"), None))
        .unwrap();
    let client = Client::test("http://127.0.0.1:0".into());

    assert!(create(&client, "invalid name", "1.0", "Alex", false).is_err());
    assert!(active_profile(None).is_err());
    create(&client, "one", "1.0", "Alex", false).unwrap();
    assert_eq!(active_profile(None).unwrap(), "one");
    create(&client, "two", "1.0", "Alex", false).unwrap();
    assert_eq!(active_profile(None).unwrap(), "one");

    set_active_profile("two").unwrap();
    assert!(create(&client, "one", "1.0", "Alex", false).is_err());
    create(&client, "three", "1.0", "Alex", false).unwrap();
    assert_eq!(active_profile(None).unwrap(), "two");

    graph()
        .unwrap()
        .connection
        .execute("DELETE FROM settings WHERE key = 'active_profile'", [])
        .unwrap();
    create(&client, "four", "1.0", "Alex", false).unwrap();
    assert!(active_profile(None).is_err());
}

#[test]
fn profile_configuration_and_managed_projects_survive_game_directory_removal() {
    let _home = Home::new();
    graph()
        .unwrap()
        .transaction(|tx| tx.upsert_node(&version_key("1.0"), None))
        .unwrap();
    let client = Client::test("http://127.0.0.1:0".into());
    create(&client, "one", "1.0", "Alex", false).unwrap();
    create(&client, "two", "1.0", "Blair", false).unwrap();
    save_managed(
        "one",
        &[ManagedProject {
            id: "project-id".into(),
            slug: "example".into(),
            category: "mod".into(),
            filename: "example.jar".into(),
            sha1: "0123456789012345678901234567890123456789".into(),
            version_id: Some("version-id".into()),
        }],
    )
    .unwrap();

    fs::remove_dir_all(root().unwrap()).unwrap();

    assert_eq!(active_profile(None).unwrap(), "one");
    let profile = load("one").unwrap();
    assert_eq!(profile.version, "1.0");
    assert_eq!(profile.username, "Alex");
    let projects = managed_projects("one").unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "project-id");
    assert_eq!(projects[0].slug, "example");
    assert_eq!(projects[0].filename, "example.jar");
    assert_eq!(projects[0].version_id.as_deref(), Some("version-id"));
    let profiles = list_profiles().unwrap();
    assert_eq!(profiles.len(), 2);
    assert!(profiles.iter().any(|name| name == "one"));
    assert!(profiles.iter().any(|name| name == "two"));

    delete_profile_config("one").unwrap();
    assert_eq!(list_profiles().unwrap(), vec!["two"]);
    assert!(active_profile(None).is_err());
    assert!(load("one").is_err());
    assert!(managed_projects("one").unwrap().is_empty());
    assert_eq!(load("two").unwrap().username, "Blair");
    assert_eq!(active_profile(Some("two".into())).unwrap(), "two");
}

#[test]
fn set_username_updates_only_the_selected_profile() {
    let _home = Home::new();
    for (name, username, fabric) in [("one", "Alex", true), ("two", "Blair", false)] {
        save(
            name,
            &ProfileData {
                version: "1.20.1".into(),
                username: username.into(),
                fabric,
            },
        )
        .unwrap();
    }

    set_username("one", "NewPlayer").unwrap();

    let updated = load("one").unwrap();
    assert_eq!(updated.username, "NewPlayer");
    assert_eq!(updated.version, "1.20.1");
    assert!(updated.fabric);
    assert_eq!(load("two").unwrap().username, "Blair");
    assert!(set_username("one", "not valid").is_err());
    assert!(set_username("missing", "NewPlayer").is_err());
}

#[test]
fn active_profile_must_exist() {
    let _home = Home::new();
    assert!(active_profile(None).is_err());
    save(
        "one",
        &ProfileData {
            version: "1.0".into(),
            username: "Alex".into(),
            fabric: false,
            ..Default::default()
        },
    )
    .unwrap();
    set_active_profile("one").unwrap();
    assert_eq!(active_profile(None).unwrap(), "one");
    assert!(active_profile(Some("missing".into())).is_err());
}

#[test]
fn manifest_refresh_falls_back_to_valid_cache() {
    let _home = Home::new();
    let metadata = b"{}";
    let server = Fixture::new(HashMap::from([(
        String::from("/mc/game/version_manifest_v2.json"),
        fixture_manifest(metadata),
    )]));
    let client = Client::test(server.base.clone());
    assert_eq!(manifest(&client).unwrap().versions.len(), 2);
    let cache = root().unwrap().join("store/version_manifest_v2.json");
    assert!(cache.is_file());
    // A server with no manifest returns 404; the previously refreshed cache remains usable.
    let missing = Fixture::new(HashMap::new());
    let unavailable = Client::test(missing.base.clone());
    assert_eq!(manifest(&unavailable).unwrap().versions[0].id, "1.0");
    assert_eq!(
        missing
            .requests
            .lock()
            .unwrap()
            .get("/mc/game/version_manifest_v2.json"),
        Some(&1)
    );

    fs::write(&cache, b"not json").unwrap();
    assert!(manifest(&unavailable).is_err());
    fs::remove_file(&cache).unwrap();
    assert!(manifest(&unavailable).is_err());
}

#[test]
fn fabric_name_only_library_downloads_from_maven_fixture() {
    let _home = Home::new();
    let library = b"fabric-library-jar";
    let profile = serde_json::to_vec(&serde_json::json!({
        "libraries": [
            {"name":"net.fabricmc:tiny-remapper:0.10.3"},
            {"name":"net.fabricmc:tiny-remapper:0.10.3"}
        ]
    }))
    .unwrap();
    let server = Fixture::new(HashMap::from([
        (
            "/v2/versions/loader/1.0".into(),
            serde_json::to_vec(&serde_json::json!([
                {"loader":{"stable":true,"version":"0.16.0"}}
            ]))
            .unwrap(),
        ),
        (
            "/v2/versions/loader/1.0/0.16.0/profile/json".into(),
            profile,
        ),
        (
            "/net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar".into(),
            library.to_vec(),
        ),
    ]));
    let mut p = ProfileData {
        version: "1.0".into(),
        username: "Alex".into(),
        fabric: false,
        ..Default::default()
    };
    enable_fabric(&Client::test(server.base.clone()), &mut p).unwrap();
    assert!(p.fabric);
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .get("/net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar"),
        Some(&1)
    );
    assert_eq!(
        fs::read(
            root()
                .unwrap()
                .join("store/libraries/net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar")
        )
        .unwrap(),
        library
    );
    let cached: Value =
        serde_json::from_slice(&fs::read(root().unwrap().join("store/fabric/1.0.json")).unwrap())
            .unwrap();
    let (relative, url, _, _) = fabric_library(&cached["libraries"][0]).unwrap();
    assert_eq!(
        relative.to_string_lossy(),
        "net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar"
    );
    assert!(url.ends_with("/tiny-remapper-0.10.3.jar"));
    let db = graph().unwrap();
    let profile_url: String = db
        .connection
        .query_row(
            "SELECT url FROM asset_sources WHERE node = ?1",
            [file_key(&root().unwrap().join("store/fabric/1.0.json"))],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        profile_url,
        "https://meta.fabricmc.net/v2/versions/loader/1.0/0.16.0/profile/json"
    );
    let library_url: String = db
        .connection
        .query_row(
            "SELECT url FROM asset_sources WHERE node = ?1",
            [file_key(
                &root().unwrap().join("store/libraries").join(relative),
            )],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(library_url, url);
    assert!(fabric_coordinate("../../oops:bad:1").is_err());
}

#[test]
fn component_metadata_shows_activity_while_server_withholds_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
    let (requested, requests) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        for body in [
            br#"[{"loader":{"stable":true,"version":"0.16.0"}}]"#.as_slice(),
            br#"{"libraries":[]}"#.as_slice(),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 8192];
            let n = stream.read(&mut request).unwrap();
            requested
                .send(String::from_utf8_lossy(&request[..n]).into_owned())
                .unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });
    let mut progress =
        InstallProgress::with_title("Installing Fabric for Minecraft", "1.0").unwrap();
    let observer = progress.observer();
    let fabric_client = client.clone();
    let fabric = thread::spawn(move || fabric_loader(&fabric_client, "1.0", &mut progress));
    for (path, activity) in [
        ("/v2/versions/loader/1.0 ", "Fetching Fabric loaders"),
        (
            "/v2/versions/loader/1.0/0.16.0/profile/json ",
            "Fetching Fabric profile",
        ),
    ] {
        assert!(
            requests
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains(path)
        );
        let panel = observer.render_after(Duration::from_secs(3));
        assert!(panel.contains(activity), "{panel}");
        assert!(panel.contains("Elapsed: 3s"), "{panel}");
        release.send(()).unwrap();
    }
    fabric.join().unwrap().unwrap();
    server.join().unwrap();
}

#[test]
fn install_downloads_artifacts_concurrently() {
    let _home = Home::new();
    let old = std::env::var_os("CRAFTMC_DOWNLOAD_CONCURRENCY");
    unsafe { std::env::set_var("CRAFTMC_DOWNLOAD_CONCURRENCY", "2") };
    let jar = b"client";
    let library = b"library";
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [{"name": "fixture", "downloads": {"artifact": {
            "path": "fixture/library.jar", "url": "https://piston-meta.mojang.com/library.jar",
            "sha1": sha(library), "size": library.len()
        }}}],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}}
    }))
    .unwrap();
    let manifest = fixture_manifest(&metadata);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut pending = Vec::new();
        while pending.len() < 2 && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = [0; 4096];
                    let n = stream.read(&mut request).unwrap();
                    let request = String::from_utf8_lossy(&request[..n]);
                    let path = request.split_whitespace().nth(1).unwrap();
                    let body = match path {
                        "/mc/game/version_manifest_v2.json" => manifest.as_slice(),
                        "/version.json" => metadata.as_slice(),
                        "/client.jar" => {
                            pending.push((stream, jar.as_slice()));
                            continue;
                        }
                        "/library.jar" => {
                            pending.push((stream, library.as_slice()));
                            continue;
                        }
                        _ => panic!("unexpected request: {path}"),
                    };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("{e}"),
            }
        }
        let overlap = pending.len();
        for (mut stream, body) in pending {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
        }
        overlap
    });
    let result = install(&client, "1.0");
    match old {
        Some(value) => unsafe { std::env::set_var("CRAFTMC_DOWNLOAD_CONCURRENCY", value) },
        None => unsafe { std::env::remove_var("CRAFTMC_DOWNLOAD_CONCURRENCY") },
    }
    assert_eq!(server.join().unwrap(), 2, "artifact requests must overlap");
    result.unwrap();
    assert!(installed("1.0").unwrap());
}

fn repair_fixture() -> Fixture {
    let jar = b"repair-client";
    let library = b"repair-library";
    let asset = b"repair-asset";
    let hash = sha(asset);
    let index = serde_json::to_vec(&serde_json::json!({"objects": {
        "fixture": {"hash": hash, "size": asset.len()}
    }}))
    .unwrap();
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [{"name": "fixture:library:1", "downloads": {
            "artifact": {"path": "fixture/library.jar", "url": "https://piston-meta.mojang.com/library.jar",
                "sha1": sha(library), "size": library.len()}
        }}],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}},
        "assetIndex": {"id": "fixture", "url": "https://piston-meta.mojang.com/index.json",
            "sha1": sha(&index), "size": index.len()}
    })).unwrap();
    let project = dependency_fixture_version("example", serde_json::json!([]));
    Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata),
        ("/client.jar".into(), jar.to_vec()),
        ("/library.jar".into(), library.to_vec()),
        ("/index.json".into(), index),
        (format!("/{}/{}", &hash[..2], hash), asset.to_vec()),
        (
            "/v2/project/example".into(),
            serde_json::to_vec(&serde_json::json!({
                "id": "example", "slug": "example", "project_type": "mod"
            }))
            .unwrap(),
        ),
        (
            "/v2/project/example/version".into(),
            serde_json::to_vec(&vec![project]).unwrap(),
        ),
        ("/example.jar".into(), b"example".to_vec()),
    ]))
}

#[test]
fn repair_restores_missing_and_corrupt_files_without_fetching_intact_files() {
    let _home = Home::new();
    let server = repair_fixture();
    let client = Client::test(server.base.clone());
    install(&client, "1.0").unwrap();
    let store = root().unwrap().join("store");
    let jar = store.join("versions/1.0/1.0.jar");
    let library = store.join("libraries/fixture/library.jar");
    fs::remove_file(&jar).unwrap();
    fs::write(&library, b"broken-library").unwrap();
    let before = server.requests.lock().unwrap().clone();

    repair(&client).unwrap();

    assert_eq!(fs::read(&jar).unwrap(), b"repair-client");
    assert_eq!(fs::read(&library).unwrap(), b"repair-library");
    let mut expected = before;
    *expected.get_mut("/client.jar").unwrap() += 1;
    *expected.get_mut("/library.jar").unwrap() += 1;
    assert_eq!(*server.requests.lock().unwrap(), expected);
    repair(&client).unwrap();
    assert_eq!(*server.requests.lock().unwrap(), expected);
}

#[test]
fn repair_rejects_bad_download_without_replacing_existing_file() {
    let _home = Home::new();
    let server = repair_fixture();
    install(&Client::test(server.base.clone()), "1.0").unwrap();
    let jar = root().unwrap().join("store/versions/1.0/1.0.jar");
    fs::write(&jar, b"damaged").unwrap();
    let bad = Fixture::new(HashMap::from([(
        "/client.jar".into(),
        b"bad download".to_vec(),
    )]));

    assert!(repair(&Client::test(bad.base.clone())).is_err());
    assert_eq!(fs::read(&jar).unwrap(), b"damaged");
    assert_eq!(bad.requests.lock().unwrap().get("/client.jar"), Some(&1));
    repair(&Client::test(server.base.clone())).unwrap();
    assert_eq!(fs::read(&jar).unwrap(), b"repair-client");
}

#[test]
fn repair_restores_deleted_game_directory_and_profile_managed_files() {
    let _home = Home::new();
    let server = repair_fixture();
    let client = Client::test(server.base.clone());
    create(&client, "one", "1.0", "Alex", false).unwrap();
    create(&client, "two", "1.0", "Blair", false).unwrap();
    for name in ["one", "two"] {
        let mut profile = load(name).unwrap();
        profile.fabric = true;
        save(name, &profile).unwrap();
        add_project(&client, name, "example", false).unwrap();
    }
    let game_root = root().unwrap();
    fs::remove_dir_all(&game_root).unwrap();

    repair(&client).unwrap();

    assert_eq!(active_profile(None).unwrap(), "one");
    assert_eq!(load("one").unwrap().username, "Alex");
    assert_eq!(load("two").unwrap().username, "Blair");
    assert_eq!(
        fs::read(game_root.join("store/versions/1.0/1.0.jar")).unwrap(),
        b"repair-client"
    );
    assert_eq!(
        fs::read(game_root.join("store/libraries/fixture/library.jar")).unwrap(),
        b"repair-library"
    );
    let asset_hash = sha(b"repair-asset");
    assert_eq!(
        fs::read(
            game_root
                .join("store/assets/objects")
                .join(&asset_hash[..2])
                .join(&asset_hash)
        )
        .unwrap(),
        b"repair-asset"
    );
    assert_eq!(
        fs::read(game_root.join("store/modrinth").join(sha(b"example"))).unwrap(),
        b"example"
    );
    for name in ["one", "two"] {
        let game = profile_path(name).unwrap().join("game");
        for dir in ["saves", "config", "mods", "resourcepacks", "shaderpacks"] {
            assert!(game.join(dir).is_dir());
        }
        assert_eq!(fs::read(game.join("mods/example.jar")).unwrap(), b"example");
        assert_eq!(managed_projects(name).unwrap().len(), 1);
    }
}

#[test]
fn repair_preserves_unmanaged_files_at_managed_paths() {
    let _home = Home::new();
    let server = repair_fixture();
    let client = Client::test(server.base.clone());
    create(&client, "one", "1.0", "Alex", false).unwrap();
    let mut profile = load("one").unwrap();
    profile.fabric = true;
    save("one", &profile).unwrap();
    add_project(&client, "one", "example", false).unwrap();
    let mods = profile_path("one").unwrap().join("game/mods");
    let managed = mods.join("example.jar");
    fs::remove_file(&managed).unwrap();
    fs::write(&managed, b"user replacement").unwrap();
    fs::write(mods.join("unrelated.jar"), b"unrelated").unwrap();

    assert!(repair(&client).is_err());
    assert_eq!(fs::read(managed).unwrap(), b"user replacement");
    assert_eq!(fs::read(mods.join("unrelated.jar")).unwrap(), b"unrelated");
}

#[test]
fn install_downloads_assets_and_reuses_verified_cache() {
    let _home = Home::new();
    let jar = b"client";
    let library = b"library";
    let asset = b"asset";
    let hash = sha(asset);
    let index = serde_json::to_vec(&serde_json::json!({"objects": {
        "fixture": {"hash": hash, "size": asset.len()},
        "same bytes, another logical name": {"hash": hash, "size": asset.len()}
    }}))
    .unwrap();
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [{"name": "fixture:library:1", "downloads": {
            "artifact": {"path": "fixture/library.jar", "url": "https://piston-meta.mojang.com/library.jar",
                "sha1": sha(library), "size": library.len()}
        }}],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}},
        "assetIndex": {"id": "fixture", "url": "https://piston-meta.mojang.com/index.json",
            "sha1": sha(&index), "size": index.len()}
    }))
    .unwrap();
    let server = Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata.clone()),
        ("/client.jar".into(), jar.to_vec()),
        ("/library.jar".into(), library.to_vec()),
        ("/index.json".into(), index),
        (format!("/{}/{}", &hash[..2], hash), asset.to_vec()),
    ]));
    install(&Client::test(server.base.clone()), "1.0").unwrap();
    assert_eq!(
        fs::read(
            root()
                .unwrap()
                .join("store/assets/objects")
                .join(&hash[..2])
                .join(&hash)
        )
        .unwrap(),
        asset
    );
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .get(&format!("/{}/{}", &hash[..2], hash)),
        Some(&1)
    );
    assert_eq!(server.requests.lock().unwrap().values().sum::<usize>(), 6);
    // Metadata remains available but every artifact route now returns 404.
    let cached = Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata),
    ]));
    install(&Client::test(cached.base.clone()), "1.0").unwrap();
    assert_eq!(cached.requests.lock().unwrap().values().sum::<usize>(), 0);
    assert!(installed("1.0").unwrap());
}

#[test]
fn profile_creation_installs_and_reuses_indexed_version() {
    let _home = Home::new();
    let jar = b"fixture-client";
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}}
    }))
    .unwrap();
    let server = Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata),
        ("/client.jar".into(), jar.to_vec()),
    ]));
    let client = Client::test(server.base.clone());
    create(&client, "first", "1.0", "player", false).unwrap();
    assert!(installed("1.0").unwrap());
    assert_eq!(load("first").unwrap().version, "1.0");
    assert_eq!(
        fs::read(root().unwrap().join("store/versions/1.0/1.0.jar")).unwrap(),
        jar
    );
    for dir in ["saves", "config", "mods", "resourcepacks", "shaderpacks"] {
        assert!(
            profile_path("first")
                .unwrap()
                .join("game")
                .join(dir)
                .is_dir()
        );
    }
    assert_eq!(server.requests.lock().unwrap().values().sum::<usize>(), 3);

    // SQLite, not the presence of the shared file, determines whether to download again.
    fs::remove_file(root().unwrap().join("store/versions/1.0/1.0.jar")).unwrap();
    create(&client, "second", "1.0", "player", false).unwrap();
    assert_eq!(server.requests.lock().unwrap().values().sum::<usize>(), 3);
    assert_eq!(load("second").unwrap().version, "1.0");
    let roots = graph().unwrap().transaction(|tx| tx.roots()).unwrap();
    assert!(
        roots
            .iter()
            .any(|r| r.root == "profile:first:version" && !r.manual)
    );
    assert!(
        roots
            .iter()
            .any(|r| r.root == "profile:second:version" && !r.manual)
    );
    assert!(!roots.iter().any(|r| r.root == "manual:version:1.0"));
}

#[test]
fn profile_creation_enables_and_reuses_fabric() {
    let _home = Home::new();
    let jar = b"fixture-client";
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}}
    }))
    .unwrap();
    let server = Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata),
        ("/client.jar".into(), jar.to_vec()),
        (
            "/v2/versions/loader/1.0".into(),
            serde_json::to_vec(&serde_json::json!([
                {"loader":{"stable":true,"version":"0.16.0"}}
            ]))
            .unwrap(),
        ),
        (
            "/v2/versions/loader/1.0/0.16.0/profile/json".into(),
            serde_json::to_vec(&serde_json::json!({"libraries":[]})).unwrap(),
        ),
    ]));
    let client = Client::test(server.base.clone());
    create(&client, "fabric", "1.0", "Alex", true).unwrap();
    let profile = load("fabric").unwrap();
    assert_eq!(profile.username, "Alex");
    assert!(profile.fabric);
    let roots = graph().unwrap().transaction(|tx| tx.roots()).unwrap();
    assert!(
        roots
            .iter()
            .any(|r| r.root == "profile:fabric:fabric" && !r.manual)
    );
    let requests = server.requests.lock().unwrap().values().sum::<usize>();
    create(&client, "another", "1.0", "Alex", true).unwrap();
    assert!(load("another").unwrap().fabric);
    assert_eq!(
        server.requests.lock().unwrap().values().sum::<usize>(),
        requests
    );
}

#[test]
fn profile_creation_fabric_failure_does_not_create_profile() {
    let _home = Home::new();
    let jar = b"fixture-client";
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": "1.0", "libraries": [],
        "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
            "sha1": sha(jar), "size": jar.len()}}
    }))
    .unwrap();
    let server = Fixture::new(HashMap::from([
        (
            "/mc/game/version_manifest_v2.json".into(),
            fixture_manifest(&metadata),
        ),
        ("/version.json".into(), metadata),
        ("/client.jar".into(), jar.to_vec()),
        ("/v2/versions/loader/1.0".into(), b"[]".to_vec()),
    ]));
    let client = Client::test(server.base.clone());
    assert!(create(&client, "failed", "1.0", "Alex", true).is_err());
    assert!(!profile_path("failed").unwrap().exists());
    let roots = graph().unwrap().transaction(|tx| tx.roots()).unwrap();
    assert!(!roots.iter().any(|r| r.root.starts_with("profile:failed:")));
}

#[test]
fn profile_creation_failure_does_not_create_profile() {
    let _home = Home::new();
    let server = Fixture::new(HashMap::new());
    let client = Client::test(server.base.clone());
    assert!(create(&client, "failed", "1.0", "player", false).is_err());
    assert!(!profile_path("failed").unwrap().exists());
    assert!(!installed("1.0").unwrap());
}

#[test]
fn install_verifies_downloads_and_rejects_hash_mismatch() {
    let _home = Home::new();
    let jar = b"fixture-client-jar";
    let metadata = serde_json::to_vec(&serde_json::json!({"id":"1.0","downloads":{"client":{"url":"https://piston-meta.mojang.com/client.jar","sha1":sha(jar),"size":jar.len()}},"libraries":[]})).unwrap();
    let manifest_bytes = fixture_manifest(&metadata);
    let server = Fixture::new(HashMap::from([
        (
            String::from("/mc/game/version_manifest_v2.json"),
            manifest_bytes,
        ),
        (String::from("/version.json"), metadata),
        (String::from("/client.jar"), jar.to_vec()),
    ]));
    let client = Client::test(server.base.clone());
    install(&client, "1.0").unwrap();
    assert!(installed("1.0").unwrap());
    assert!(!root().unwrap().join("profiles").exists());

    let _ = fs::remove_dir_all(root().unwrap().join("store"));
    fs::remove_file(database_path().unwrap()).unwrap();
    let bad = b"wrong-client-jar";
    let metadata = serde_json::to_vec(&serde_json::json!({"id":"1.0","downloads":{"client":{"url":"https://piston-meta.mojang.com/client.jar","sha1":sha(jar),"size":jar.len()}},"libraries":[]})).unwrap();
    let server = Fixture::new(HashMap::from([
        (
            String::from("/mc/game/version_manifest_v2.json"),
            fixture_manifest(&metadata),
        ),
        (String::from("/version.json"), metadata),
        (String::from("/client.jar"), bad.to_vec()),
    ]));
    assert!(install(&Client::test(server.base.clone()), "1.0").is_err());
    assert!(!root().unwrap().join("store/versions/1.0/1.0.jar").exists());
}

#[cfg(unix)]
#[test]
fn profiles_are_isolated_and_launch_uses_profile_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let _home = Home::new();
    let jar = b"jar";
    let metadata = serde_json::json!({"id":"1.0","mainClass":"fixture.Main","downloads":{"client":{"sha1":sha(jar),"size":jar.len()}},"libraries":[],"minecraftArguments":"--username ${auth_player_name} --gameDir ${game_directory} --assetsDir ${game_assets} --assetIndex ${assets_index_name}"});
    let store = root().unwrap().join("store/versions/1.0");
    fs::create_dir_all(&store).unwrap();
    fs::write(
        store.join("1.0.json"),
        serde_json::to_vec(&metadata).unwrap(),
    )
    .unwrap();
    fs::write(store.join("1.0.jar"), jar).unwrap();
    graph()
        .unwrap()
        .transaction(|tx| {
            register_files(
                tx,
                &version_key("1.0"),
                &[store.join("1.0.json"), store.join("1.0.jar")],
            )?;
            tx.set_root("manual:version:1.0", &version_key("1.0"), true)
        })
        .unwrap();
    for (name, username) in [("A", "Alex"), ("B", "Blair")] {
        let dir = profile_path(name).unwrap();
        fs::create_dir_all(dir.join("game/saves")).unwrap();
        fs::create_dir_all(dir.join("game/mods")).unwrap();
        fs::create_dir_all(dir.join("game/resourcepacks")).unwrap();
        fs::create_dir_all(dir.join("game/shaderpacks")).unwrap();
        save(
            name,
            &ProfileData {
                version: "1.0".into(),
                username: username.into(),
                fabric: false,
                ..Default::default()
            },
        )
        .unwrap();
    }
    fs::write(
        profile_path("A").unwrap().join("game/saves/only-a"),
        b"save",
    )
    .unwrap();
    assert!(
        !profile_path("B")
            .unwrap()
            .join("game/saves/only-a")
            .exists()
    );
    let bindir = _home.dir.join("bin");
    fs::create_dir_all(&bindir).unwrap();
    let capture = _home.dir.join("args");
    let java = bindir.join("java");
    fs::write(
        &java,
        format!(
            "#!/bin/sh\nif [ \"$1\" = '-version' ]; then echo 'openjdk version \"21.0.1\"' >&2; exit 0; fi\nprintf '%s\\n' \"$@\" > '{}'\n",
            capture.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    let previous_path = std::env::var_os("PATH");
    unsafe { std::env::set_var("PATH", &bindir) };
    let original = serde_json::to_value(load("A").unwrap()).unwrap();

    assert_eq!(do_launch("A", None).unwrap(), 0);
    let legacy_args = fs::read_to_string(&capture).unwrap();
    assert!(legacy_args.contains("--assetIndex\nlegacy"));
    assert!(legacy_args.contains(&format!(
        "--assetsDir\n{}",
        root().unwrap().join("store/assets").display()
    )));
    assert!(
        fs::read_to_string(&capture)
            .unwrap()
            .contains("--username\nAlex")
    );
    assert_eq!(do_launch("A", Some("Override")).unwrap(), 0);
    assert!(
        fs::read_to_string(&capture)
            .unwrap()
            .contains("--username\nOverride")
    );
    assert_eq!(do_launch("A", None).unwrap(), 0);
    assert!(
        fs::read_to_string(&capture)
            .unwrap()
            .contains("--username\nAlex")
    );
    assert_eq!(serde_json::to_value(load("A").unwrap()).unwrap(), original);
    assert!(do_launch("A", Some("bad name")).is_err());
    assert_eq!(serde_json::to_value(load("A").unwrap()).unwrap(), original);
    assert_eq!(do_launch("B", None).unwrap(), 0);
    let args = fs::read_to_string(&capture).unwrap();
    assert!(args.contains("--username\nBlair"));
    assert!(args.contains(profile_path("B").unwrap().join("game").to_str().unwrap()));

    // Modern version metadata supplies its own -cp, which must not override
    // the launcher classpath with an empty value, with or without Fabric.
    let library = root().unwrap().join("store/libraries/fixture/base.jar");
    fs::create_dir_all(library.parent().unwrap()).unwrap();
    fs::write(&library, b"base").unwrap();
    let mut modern = metadata.clone();
    modern.as_object_mut().unwrap().remove("minecraftArguments");
    modern["libraries"] =
        serde_json::json!([{"downloads":{"artifact":{"path":"fixture/base.jar"}}}]);
    let assets_dir = root().unwrap().join("store/assets");
    let index = serde_json::to_vec(&serde_json::json!({"objects": {}})).unwrap();
    fs::create_dir_all(assets_dir.join("indexes")).unwrap();
    fs::write(assets_dir.join("indexes/fixture-index.json"), &index).unwrap();
    modern["assetIndex"] =
        serde_json::json!({"id":"fixture-index", "sha1":sha(&index), "size":index.len()});
    modern["assets"] = "different-name".into();
    modern["arguments"] = serde_json::json!({"jvm":["-cp", "${classpath}"], "game":[
        "--assetIndex", "${assets_index_name}", "--assetsDir", "${assets_root}",
        "--username", "${auth_player_name}",
        {"rules":[{"action":"allow","features":{"has_quick_plays_support":true}}],"value":["--quickPlayPath","${quickPlayPath}"]},
        {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}],"value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
        {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],"value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]},
        {"rules":[{"action":"allow","features":{"is_quick_play_realms":true}}],"value":["--quickPlayRealms","${quickPlayRealms}"]},
        {"rules":[{"action":"allow","features":{"is_demo_user":true}}],"value":"--demo"},
        {"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],"value":["--width","${resolution_width}"]},
        {"rules":[{"action":"allow","features":{"is_demo_user":false}}],"value":"--not-demo"},
        {"rules":[{"action":"allow"},{"action":"disallow","os":{"name":os_name()}}],"value":"--excluded"},
        {"rules":[{"action":"disallow"},{"action":"allow","os":{"name":os_name()}}],"value":["--included","yes"]}
    ]});
    fs::write(store.join("1.0.json"), serde_json::to_vec(&modern).unwrap()).unwrap();
    let fabric_library_path = root()
        .unwrap()
        .join("store/libraries/net/fabricmc/loader/1/loader-1.jar");
    fs::create_dir_all(fabric_library_path.parent().unwrap()).unwrap();
    fs::write(&fabric_library_path, b"loader").unwrap();
    let fabric_path = root().unwrap().join("store/fabric/1.0.json");
    fs::create_dir_all(fabric_path.parent().unwrap()).unwrap();
    fs::write(
        &fabric_path,
        serde_json::to_vec(&serde_json::json!({
            "mainClass":"fixture.FabricMain",
            "libraries":[{"name":"net.fabricmc:loader:1"}],
            "arguments":{"game":[
                {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],"value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]},
                "--fabric-fixture"
            ]}
        }))
        .unwrap(),
    )
    .unwrap();
    for fabric in [false, true] {
        let mut profile = load("A").unwrap();
        profile.fabric = fabric;
        save("A", &profile).unwrap();
        assert_eq!(do_launch("A", None).unwrap(), 0);
        let captured = fs::read_to_string(&capture).unwrap();
        let args: Vec<_> = captured.lines().collect();
        let main = if fabric {
            "fixture.FabricMain"
        } else {
            "fixture.Main"
        };
        let main_index = args.iter().position(|arg| *arg == main).unwrap();
        let cp_index = args[..main_index]
            .iter()
            .rposition(|arg| *arg == "-cp")
            .unwrap();
        let paths: Vec<_> = std::env::split_paths(args[cp_index + 1]).collect();
        assert!(paths.contains(&store.join("1.0.jar")));
        assert!(paths.contains(&library));
        assert_eq!(paths.contains(&fabric_library_path), fabric);
        let game_args = &args[main_index + 1..];
        assert!(
            game_args
                .windows(2)
                .any(|pair| pair == ["--assetIndex", "fixture-index"])
        );
        assert!(
            game_args
                .windows(2)
                .any(|pair| pair == ["--assetsDir", assets_dir.to_str().unwrap()])
        );
        assert!(
            game_args
                .windows(2)
                .any(|pair| pair == ["--username", "Alex"])
        );
        assert_eq!(game_args.contains(&"--fabric-fixture"), fabric);
        assert!(game_args.contains(&"--not-demo"));
        assert!(
            game_args
                .windows(2)
                .any(|pair| pair == ["--included", "yes"])
        );
        for excluded in [
            "--quickPlayPath",
            "--quickPlaySingleplayer",
            "--quickPlayMultiplayer",
            "--quickPlayRealms",
            "--demo",
            "--width",
            "--excluded",
        ] {
            assert!(
                !game_args.contains(&excluded),
                "unexpected game argument: {excluded}"
            );
        }
        assert!(!game_args.iter().any(|arg| arg.contains("${")));
    }
    if let Some(path) = previous_path {
        unsafe { std::env::set_var("PATH", path) };
    } else {
        unsafe { std::env::remove_var("PATH") };
    }
}

#[test]
fn legacy_assets_are_rebuilt_from_shared_objects_per_profile() {
    let home = Home::new();
    let assets = home.dir.join("assets");
    let game = home.dir.join("profile/game");
    let contents = b"legacy sound";
    let hash = sha(contents);
    let object = assets.join("objects").join(&hash[..2]).join(&hash);
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fs::write(&object, contents).unwrap();
    fs::create_dir_all(assets.join("indexes")).unwrap();
    fs::write(
        assets.join("indexes/old.json"),
        serde_json::to_vec(&serde_json::json!({
            "virtual": true, "map_to_resources": true,
            "objects": {"sound/test.ogg": {"hash": hash, "size": contents.len()}}
        }))
        .unwrap(),
    )
    .unwrap();
    let meta = serde_json::json!({"assetIndex": {"id": "old"}});
    let virtual_dir = prepare_legacy_assets(&meta, &assets, &game, "old").unwrap();
    assert_eq!(virtual_dir, assets.join("virtual/old"));
    assert_eq!(
        fs::read(virtual_dir.join("sound/test.ogg")).unwrap(),
        contents
    );
    let mapped = game.join("resources/sound/test.ogg");
    assert_eq!(fs::read(&mapped).unwrap(), contents);
    fs::write(&mapped, b"corrupt").unwrap();
    prepare_legacy_assets(&meta, &assets, &game, "old").unwrap();
    assert_eq!(fs::read(mapped).unwrap(), contents);
    let other = home.dir.join("other/game");
    prepare_legacy_assets(&meta, &assets, &other, "old").unwrap();
    assert_eq!(
        fs::read(other.join("resources/sound/test.ogg")).unwrap(),
        contents
    );
}

#[test]
fn legacy_arguments_preserve_quoted_values() {
    assert_eq!(
        legacy_args("--username \"A B\" --gameDir 'some path'"),
        vec!["--username", "A B", "--gameDir", "some path"]
    );
}
#[test]
fn profile_roundtrip() {
    let _home = Home::new();
    let p = ProfileData {
        version: "1.20.1".into(),
        username: "Alex".into(),
        fabric: true,
    };
    save("survival", &p).unwrap();
    let stored = load("survival").unwrap();
    assert_eq!(stored.version, "1.20.1");
    assert_eq!(stored.username, "Alex");
    assert!(stored.fabric);
}

#[test]
fn profile_requires_fabric_field() {
    assert!(
        serde_json::from_str::<ProfileData>(r#"{"version":"1.20.1","username":"Alex"}"#).is_err()
    );
}
#[test]
fn rejects_unsafe_profile_names() {
    assert!(validate_name("../x").is_err());
    assert!(validate_name("player_1").is_ok());
}
