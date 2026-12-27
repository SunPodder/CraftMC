#![cfg(target_os = "linux")]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "craftmc-cli-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_craftmc"))
            .args(args)
            .env("HOME", &self.0)
            .env("XDG_DATA_HOME", self.0.join("data"))
            .output()
            .unwrap()
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn profile_flag_targets_selected_profile_and_default_targets_active() {
    let home = Sandbox::new();
    home.success(&["profile", "list"]);
    let db = rusqlite::Connection::open(home.0.join("data/craftmc/index.sqlite")).unwrap();
    for name in ["active", "other"] {
        db.execute(
            "INSERT INTO profiles (name, data) VALUES (?1, ?2)",
            rusqlite::params![
                name,
                r#"{"version":"1.0","username":"Alex","fabric":false}"#
            ],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO settings (key, value) VALUES ('active_profile', 'active')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO nodes (key) VALUES ('version:2.0')", [])
        .unwrap();
    db.execute(
        "INSERT INTO roots (root, node, manual) VALUES ('manual:version:2.0', 'version:2.0', 1)",
        [],
    )
    .unwrap();
    assert!(
        home.success(&["profile", "show"])
            .contains("Profile: active (active)")
    );
    assert!(
        home.success(&["profile", "show", "--profile", "other"])
            .contains("Profile: other")
    );
    home.success(&["profile", "set-version", "2.0", "--profile", "other"]);
    assert!(
        home.success(&["profile", "show", "--profile", "other"])
            .contains("Minecraft version: 2.0")
    );
    assert!(
        home.success(&["profile", "show"])
            .contains("Minecraft version: 1.0")
    );
    let project = r#"[{"id":"example","slug":"example","category":"mod","filename":"example.jar","sha1":"0000000000000000000000000000000000000000"}]"#;
    for name in ["active", "other"] {
        db.execute(
            "UPDATE profiles SET projects = ?1 WHERE name = ?2",
            rusqlite::params![project, name],
        )
        .unwrap();
        let key = format!("project:{name}:example");
        db.execute("INSERT INTO nodes (key) VALUES (?1)", [&key])
            .unwrap();
        db.execute(
            "INSERT INTO roots (root, node, manual) VALUES (?1, ?1, 1)",
            [&key],
        )
        .unwrap();
    }
    home.success(&["project", "remove", "example", "--profile", "other"]);
    assert!(
        !home
            .success(&["profile", "show", "--profile", "other"])
            .contains("example")
    );
    assert!(home.success(&["profile", "show"]).contains("example"));
    home.success(&["profile", "delete", "--profile", "other"]);
    assert!(
        !home
            .run(&["profile", "show", "--profile", "other"])
            .status
            .success()
    );
    assert!(
        home.success(&["profile", "show"])
            .contains("Profile: active (active)")
    );
}
