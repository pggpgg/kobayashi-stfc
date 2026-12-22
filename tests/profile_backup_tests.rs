use std::fs;
use std::path::PathBuf;

use kobayashi::data::profile_index::{create_profile, load_profile_index};
use kobayashi::server::profile_backup::{export_profiles_zip, import_profiles_zip};
use uuid::Uuid;

struct TempWorkingDir {
    original: PathBuf,
    root: PathBuf,
}

impl TempWorkingDir {
    fn new() -> Self {
        let original = std::env::current_dir().expect("current directory");
        let root =
            std::env::temp_dir().join(format!("kobayashi-profile-backup-tests-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).expect("create isolated directory");
        std::env::set_current_dir(&root).expect("enter isolated directory");
        Self { original, root }
    }
}

impl Drop for TempWorkingDir {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original);
        let _ = fs::remove_dir_all(&self.root);
    }
}

// This crate contains a single test so its temporary working directory is isolated
// from every other test process.
#[test]
fn profiles_zip_round_trip_replaces_matching_ids_and_preserves_later_profiles() {
    let _dir = TempWorkingDir::new();
    let mut index = load_profile_index();
    create_profile(&mut index, Some("pilot"), "Pilot").unwrap();
    create_profile(&mut index, Some("demo"), "Demo").unwrap();
    let original = br#"{"name":"Demo","research":[1,2,3]}"#;
    fs::write("profiles/demo/profile.json", original).unwrap();
    fs::write("profiles/demo/binary.dat", [0, 128, 255]).unwrap();
    fs::create_dir_all("profiles/local").unwrap();
    fs::write("profiles/local/profile.json", b"unlisted archive data").unwrap();

    let archive = export_profiles_zip().expect("export compressed backup");
    fs::remove_file("profiles/local/profile.json").unwrap();
    fs::remove_dir("profiles/local").unwrap();
    create_profile(&mut index, Some("local"), "Local").unwrap();
    fs::write("profiles/local/profile.json", b"local data").unwrap();
    fs::write("profiles/demo/profile.json", b"changed after export").unwrap();
    fs::write("profiles/pilot/new-file.txt", b"only in previous tree").unwrap();

    import_profiles_zip(&archive).expect("restore compressed backup");

    let restored = load_profile_index();
    assert_eq!(restored.profiles, index.profiles);
    assert_eq!(restored.default_id, index.default_id);
    assert_eq!(
        fs::read("profiles/local/profile.json").unwrap(),
        b"local data"
    );
    assert_eq!(fs::read("profiles/demo/profile.json").unwrap(), original);
    assert_eq!(fs::read("profiles/demo/binary.dat").unwrap(), [0, 128, 255]);
    assert!(!std::path::Path::new("profiles/pilot/new-file.txt").exists());
    assert_eq!(
        fs::read("profiles.before_restore/demo/profile.json").unwrap(),
        b"changed after export"
    );
    assert_eq!(
        fs::read("profiles.before_restore/pilot/new-file.txt").unwrap(),
        b"only in previous tree"
    );
}
