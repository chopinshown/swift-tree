use std::{fs, process::Command};

#[test]
fn open_repository_from_relative_subdirectory() {
    let base = std::env::temp_dir().join(format!("swiftree-cli-{}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let repo = base.join("-my repo");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    fs::create_dir(repo.join("sub")).unwrap();
    fs::write(repo.join("sample.txt"), "sample").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_swiftree"))
        .current_dir(&base)
        .args(["--bench", "--", "-my repo/sub"])
        .output()
        .unwrap();
    fs::remove_dir_all(base).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("rows=1"));
}

#[test]
fn benchmark_rejects_multiple_directories() {
    let output = Command::new(env!("CARGO_BIN_EXE_swiftree"))
        .args(["--bench", ".", "."])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage"));
}

#[test]
fn version_flags_print_package_version_without_opening_a_repository() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_swiftree"))
            .current_dir(std::env::temp_dir())
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            concat!("Swiftree ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
        );
    }
}
