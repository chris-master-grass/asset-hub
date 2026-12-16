use derive_more::Display;
use std::str::FromStr;
use thiserror::Error;

/// A host-generated UUID v7 shared by every mount of one storage instance.
/// Only canonical lowercase text is accepted so SQLite, caches and plugins
/// agree on identity and cursor ordering.
#[derive(Clone, Debug, Display, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct StorageInstanceId(String);

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[error("expected a canonical UUID v7 storage instance ID")]
pub struct StorageInstanceIdError;

impl StorageInstanceId {
    pub fn generate() -> Self {
        Self(ah_id::UuidV7::new().to_string())
    }

    pub fn parse(input: &str) -> Result<Self, StorageInstanceIdError> {
        let uuid = input
            .parse::<ah_id::UuidV7>()
            .map_err(|_| StorageInstanceIdError)?;
        let canonical = uuid.to_string();
        if canonical != input {
            return Err(StorageInstanceIdError);
        }
        Ok(Self(canonical))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for StorageInstanceId {
    type Err = StorageInstanceIdError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::parse(input)
    }
}

impl TryFrom<String> for StorageInstanceId {
    type Error = StorageInstanceIdError;

    fn try_from(input: String) -> Result<Self, Self::Error> {
        Self::parse(&input)
    }
}
