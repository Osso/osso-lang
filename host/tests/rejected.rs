use osso_host::Library;
use std::{fs, path::Path};

#[test]
fn rejected_files_do_not_keep_open_descriptors() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    fs::read(&path).unwrap();
    let descriptors = || fs::read_dir("/proc/self/fd").unwrap().count();
    let before = descriptors();
    for _ in 0..24 {
        assert!(Library::open(&path).is_err());
    }
    assert_eq!(descriptors(), before);
}
