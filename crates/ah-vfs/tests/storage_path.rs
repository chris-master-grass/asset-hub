use std::error::Error;
use vfs_contract::StoragePathExt;
use vfs_contract::{EntryName, StoragePath, StoragePathError};

#[test]
fn root_and_relative_names_preserve_their_identity() -> Result<(), Box<dyn Error>> {
    let root = StoragePath::root();
    assert_eq!(StoragePath::try_from("")?, root);
    assert!(root.is_root());
    assert_eq!(root.name(), None);
    assert_eq!(root.parent(), None);
    assert_eq!(root.entry_names().count(), 0);

    let path = root
        .join(&EntryName::try_from("目录")?)?
        .join(&EntryName::try_from("file name.txt")?)?;
    assert_eq!(path.as_str(), "目录/file name.txt");
    assert_eq!(
        path.name().as_ref().map(EntryName::as_str),
        Some("file name.txt")
    );
    assert_eq!(path.parent(), Some(StoragePath::try_from("目录")?));
    assert_eq!(StoragePath::try_from("目录")?.parent(), Some(root));
    assert_eq!(
        path.entry_names().collect::<Vec<_>>(),
        [
            EntryName::try_from("目录")?,
            EntryName::try_from("file name.txt")?
        ]
    );
    assert_eq!(path.to_string(), "目录/file name.txt");
    assert_eq!(path.as_str().parse::<StoragePath>()?, path);
    assert_eq!(StoragePath::try_from(path.as_str())?, path);
    Ok(())
}

#[test]
fn every_input_entry_rejects_ambiguous_and_escaping_paths() {
    for input in [
        "/",
        "/absolute",
        "a/",
        "a//b",
        ".",
        "..",
        "a/./b",
        "a/../b",
        "../b",
        "C:/file",
        "C:file",
        "a:b",
        "a\\b",
        "\\\\server\\share",
        "a\0b",
    ] {
        assert!(StoragePath::try_from(input).is_err(), "accepted {input:?}");
        assert!(input.parse::<StoragePath>().is_err(), "accepted {input:?}");
    }
    for name in ["", ".", "..", "/a", "a/b", "a\\b", "C:file", "a\0b"] {
        assert!(EntryName::try_from(name).is_err());
    }
}

#[test]
fn length_limit_counts_utf8_bytes_and_applies_to_join() -> Result<(), Box<dyn Error>> {
    let maximum = format!("{}/", "a".repeat(255)).repeat(15) + &"a".repeat(254) + "/z";
    assert_eq!(StoragePath::try_from(maximum.as_str())?.as_str(), maximum);
    assert_eq!(
        StoragePath::try_from(format!("{maximum}a").as_str()),
        Err(StoragePathError::TooLong)
    );
    assert_eq!(
        StoragePath::try_from("文".repeat(vfs_contract::MAX_PATH_BYTES / 3 + 1).as_str()),
        Err(StoragePathError::TooLong)
    );
    assert_eq!(
        StoragePath::try_from(maximum.as_str())?.join(&EntryName::try_from("b")?),
        Err(StoragePathError::TooLong)
    );
    Ok(())
}
