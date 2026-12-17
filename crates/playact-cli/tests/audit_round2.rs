//! Regression tests for the second CLI audit round.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "playact-cli-audit2-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temporary directory");
        Self { path }
    }

    fn write(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write temporary file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_playact"))
        .args(arguments)
        .output()
        .expect("run playact")
}

fn directory_link(link: &Path, target: &Path) {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create directory symlink");
    }
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .expect("run mklink");
        assert!(status.success(), "create directory junction");
    }
}

fn remove_link(link: &Path) {
    #[cfg(unix)]
    let _ = fs::remove_file(link);
    #[cfg(windows)]
    let _ = fs::remove_dir(link);
}

#[test]
fn cli_errors_strip_control_characters() {
    let output = run(&["unknown\u{1b}]0;title\u{7}command"]);
    assert!(!output.status.success(), "{output:?}");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !combined.contains('\u{1b}') && !combined.contains('\u{7}'),
        "control characters must not reach the terminal: {combined:?}"
    );
}

#[test]
fn convert_recursive_refuses_symlinked_output_directory() {
    let directory = TempDir::new();
    let base = directory.path.join("base");
    fs::create_dir_all(&base).expect("create base");
    let root = base.join("root.json");
    fs::write(&root, r#"{"version":1,"root":{"type":"succeed"}}"#).expect("write root");
    let target = directory.path.join("target");
    fs::create_dir_all(&target).expect("create target");
    let link = directory.path.join("out");
    directory_link(&link, &target);

    let output = run(&[
        "convert",
        "--recursive",
        "--format",
        "yaml",
        root.to_str().expect("root path"),
        link.to_str().expect("link path"),
    ]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_dir(&target).expect("read target").count(),
        0,
        "symlinked output directory must not receive files"
    );
    remove_link(&link);
}

#[test]
fn bundle_refuses_symlinked_output_directory() {
    let directory = TempDir::new();
    let base = directory.path.join("base");
    fs::create_dir_all(&base).expect("create base");
    let root = base.join("root.json");
    fs::write(&root, r#"{"version":1,"root":{"type":"succeed"}}"#).expect("write root");
    let target = directory.path.join("target");
    fs::create_dir_all(&target).expect("create target");
    let link = directory.path.join("out");
    directory_link(&link, &target);

    let output = run(&[
        "bundle",
        root.to_str().expect("root path"),
        link.to_str().expect("link path"),
    ]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_dir(&target).expect("read target").count(),
        0,
        "symlinked bundle output must not receive files"
    );
    remove_link(&link);
}

#[test]
fn migrate_output_refuses_symlinked_output_directory() {
    let directory = TempDir::new();
    let base = directory.path.join("base");
    fs::create_dir_all(&base).expect("create base");
    let root = base.join("root.json");
    fs::write(
        &root,
        r#"{"version":0,"tree":{"type":"action","name":"anything"}}"#,
    )
    .expect("write root");
    let manifest = directory.write(
        "migrations.json",
        r#"{"version":1,"migrations":[{"from":0,"operations":[{"op":"rename_field","from":"tree","to":"root"}]}]}"#,
    );
    let target = directory.path.join("target");
    fs::create_dir_all(&target).expect("create target");
    let link = directory.path.join("out");
    directory_link(&link, &target);

    let output = run(&[
        "migrate",
        "--manifest",
        manifest.to_str().expect("manifest path"),
        "--output",
        link.to_str().expect("link path"),
        root.to_str().expect("root path"),
    ]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_dir(&target).expect("read target").count(),
        0,
        "symlinked migrate output must not receive files"
    );
    remove_link(&link);
}

#[test]
fn schema_output_does_not_create_directories_through_symlink_parent() {
    let directory = TempDir::new();
    let target = directory.path.join("target");
    fs::create_dir_all(&target).expect("create target");
    let link = directory.path.join("link");
    directory_link(&link, &target);
    let output_path = link.join("sub").join("schema.json");

    let output = run(&[
        "schema",
        "--output",
        output_path.to_str().expect("output path"),
    ]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_dir(&target).expect("read target").count(),
        0,
        "creating output parents must not follow a symlink"
    );
    remove_link(&link);
}
