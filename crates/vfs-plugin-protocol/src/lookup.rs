use crate::bound::ExecutionError as LookupValueError;
use vfs_contract::{Publication, WriteMode};

pub(crate) fn decode_write_policy(
    mode: i32,
    publication: i32,
) -> Result<(WriteMode, Publication), LookupValueError> {
    let mode = match super::WriteMode::try_from(mode) {
        Ok(super::WriteMode::CreateNew) => WriteMode::CreateNew,
        Ok(super::WriteMode::CreateOrReplace) => WriteMode::CreateOrReplace,
        _ => return Err(LookupValueError::Policy),
    };
    let publication = match super::Publication::try_from(publication) {
        Ok(super::Publication::Staged) => Publication::Staged,
        Ok(super::Publication::Atomic) => Publication::Atomic,
        _ => return Err(LookupValueError::Policy),
    };
    Ok((mode, publication))
}

pub(crate) fn decode_remove_kind(kind: i32) -> Result<vfs_contract::RemoveKind, LookupValueError> {
    let kind = match super::remove::Kind::try_from(kind) {
        Ok(super::remove::Kind::NonDirectory) => vfs_contract::RemoveKind::NonDirectory,
        Ok(super::remove::Kind::EmptyDirectory) => vfs_contract::RemoveKind::EmptyDirectory,
        _ => return Err(LookupValueError::Policy),
    };
    Ok(kind)
}

pub(crate) fn decode_rename_mode(mode: i32) -> Result<vfs_contract::RenameMode, LookupValueError> {
    let mode = match super::rename::Mode::try_from(mode) {
        Ok(super::rename::Mode::NoReplace) => vfs_contract::RenameMode::NoReplace,
        Ok(super::rename::Mode::Replace) => vfs_contract::RenameMode::Replace,
        _ => return Err(LookupValueError::Policy),
    };
    Ok(mode)
}

/// Encode the opaque link bytes without a second allocation.
pub fn encode_link_target(
    target: vfs_contract::LinkTarget,
) -> Result<super::Reply, vfs_contract::Rejection> {
    let data = target.into_bytes();
    if data.len() > super::MAX_DATA_BYTES {
        return Err(vfs_contract::Rejection::LimitExceeded);
    }
    Ok(super::Reply {
        result: Some(super::Value::Bytes(super::Empty {})),
        data,
    })
}
