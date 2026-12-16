//! Name admission for an adapter exposing an exact logical namespace.
use std::error::Error;
use vfs_contract::*;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[test]
fn native_equivalence_does_not_authorize_a_different_spelling() -> TestResult {
    // Model one case-preserving native slot with ASCII-insensitive lookup.
    // The adapter checks its authoritative spelling before using that slot.
    let native = b"Report";
    let stored = decode_entry_name(native)?;
    let access = |requested: &EntryName, may_create: bool| {
        if requested == &stored {
            Ok(())
        } else if may_create && requested.as_str().as_bytes().eq_ignore_ascii_case(native) {
            Err(Rejection::EquivalentNameOccupied)
        } else {
            Err(Rejection::NotFound)
        }
    };
    assert_eq!(access(&EntryName::try_from("Report")?, false), Ok(()));
    assert_eq!(
        access(&EntryName::try_from("report")?, false),
        Err(Rejection::NotFound)
    );
    assert_eq!(
        access(&EntryName::try_from("report")?, true),
        Err(Rejection::EquivalentNameOccupied)
    );
    Ok(())
}

#[test]
fn native_name_limits_and_logical_address_limits_have_distinct_failures() -> TestResult {
    // Model a backend with a 254-byte component limit and a reserved name.
    let validate_slot = |parent: &StoragePath, name: &EntryName| {
        let child = parent.join(name).map_err(|_| Rejection::PathTooLong)?;
        match name.as_str() {
            text if text.len() > 254 => Err(Rejection::NameTooLong),
            "reserved" => Err(Rejection::UnsupportedName),
            _ => Ok(child),
        }
    };
    let root = StoragePath::root();
    let max_native = "文".repeat(84) + "aa";
    let name = EntryName::try_from(max_native.as_str())?;
    assert_eq!(validate_slot(&root, &name)?.as_str(), max_native);
    let longer = EntryName::try_from(format!("{max_native}a").as_str())?;
    assert_eq!(validate_slot(&root, &longer), Err(Rejection::NameTooLong));
    assert_eq!(
        validate_slot(&root, &EntryName::try_from("reserved")?),
        Err(Rejection::UnsupportedName)
    );

    let segment = "a".repeat(255);
    let parent = StoragePath::try_from([segment.as_str(); 15].join("/").as_str())?;
    assert_eq!(
        validate_slot(&parent, &name)?.as_str().len(),
        MAX_PATH_BYTES - 2
    );
    let parent = parent.join(&EntryName::try_from("aa")?)?;
    assert_eq!(validate_slot(&parent, &name), Err(Rejection::PathTooLong));
    assert_eq!(validate_slot(&parent, &longer), Err(Rejection::PathTooLong));
    Ok(())
}
