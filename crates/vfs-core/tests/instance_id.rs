use vfs_core::domain::{StorageInstanceId, StorageInstanceIdError};

#[test]
fn instance_id_inputs_require_canonical_v7() {
    for input in [
        "",
        "42",
        "opaque:abc",
        "01900000-0000-7000-8000-00000000000A",
        "01900000000070008000000000000001",
        "01900000-0000-4000-8000-000000000001",
        "01900000-0000-7000-0000-000000000001",
    ] {
        assert_eq!(StorageInstanceId::parse(input), Err(StorageInstanceIdError));
        assert_eq!(
            input.parse::<StorageInstanceId>(),
            Err(StorageInstanceIdError)
        );
        assert_eq!(
            StorageInstanceId::try_from(input.to_owned()),
            Err(StorageInstanceIdError)
        );
    }
}

#[test]
fn generated_ids_are_valid_uuid_v7_values_and_round_trip() -> Result<(), Box<dyn std::error::Error>>
{
    let id: StorageInstanceId = StorageInstanceId::generate();
    let uuid: ah_id::UuidV7 = id.as_str().parse()?;
    assert_eq!(uuid.to_string(), id.as_str());
    assert_eq!(StorageInstanceId::parse(id.as_str())?, id);
    assert_eq!(StorageInstanceId::try_from(id.to_string())?, id);
    assert_ne!(StorageInstanceId::generate(), id);
    Ok(())
}
