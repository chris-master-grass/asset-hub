use vfs_contract::{
    DirectoryCursor, EntryName, PageSize, StoragePath,
    adapter::{DirectoryIdentity, DirectorySelection},
};
use vfs_core::application::dto::DirQuery;

#[test]
fn virtual_page_size_and_cursor_address_are_bounded() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(DirQuery::default().size, PageSize::DEFAULT);
    assert!(PageSize::new(0).is_err());
    assert!(PageSize::new(PageSize::MAX + 1).is_err());
    let address = StoragePath::try_from(
        (format!("{}/", "x".repeat(255)).repeat(15) + &"x".repeat(254) + "/z").as_str(),
    )?;
    let selection =
        DirectorySelection::from_lookup(address, DirectoryIdentity::from_bytes([1; 16]));
    assert!(DirectoryCursor::from_checkpoint(selection, EntryName::try_from("child")?).is_err());
    Ok(())
}
