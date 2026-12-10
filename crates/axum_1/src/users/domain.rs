//! Data types of the user registry.
//!
//! This is the lowest layer, it doesn't import anything and defines the types.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;
use uuid::Uuid;

/// Identifies one user.
///
/// Wraps a version 7 UUID. Those sort by creation time, so a map keyed by
/// `UserId` lists the users oldest first.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
// Without this the doc comment above, written for this code, becomes the public description.
#[schema(description = "Identifies one user. Ids sort by creation time.")]
pub(crate) struct UserId(Uuid);

impl UserId {
    /// Returns a new id that sorts after every id this process made before.
    pub(crate) fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A user name that passed validation.
///
/// This uses a newType pattern, the only way to build one is [`TryFrom<String>`], and `serde` deserializes
/// through it.
///
/// Code that has a `UserName` does not check it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
// The schema cannot read `MAX_CHARS`. A test keeps the two numbers equal.
#[schema(
    description = "The name of a user. It must not be blank.",
    min_length = 1,
    max_length = 64
)]
pub(crate) struct UserName(String);

impl UserName {
    /// The largest number of characters in a name.
    pub(crate) const MAX_CHARS: usize = 64;
}

impl TryFrom<String> for UserName {
    type Error = InvalidUserName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.trim().is_empty() {
            return Err(InvalidUserName::Blank);
        }
        if name.chars().count() > Self::MAX_CHARS {
            return Err(InvalidUserName::TooLong);
        }
        Ok(Self(name))
    }
}

impl From<UserName> for String {
    fn from(name: UserName) -> Self {
        name.0
    }
}

/// The reason a string is not a [`UserName`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub(crate) enum InvalidUserName {
    #[error("user name must not be blank")]
    Blank,
    #[error("user name must have at most {} characters", UserName::MAX_CHARS)]
    TooLong,
}

/// A registered user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct User {
    pub(crate) id: UserId,
    pub(crate) name: UserName,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_text() {
        let name = UserName::try_from("Ada Lovelace".to_owned()).unwrap();
        assert_eq!(String::from(name), "Ada Lovelace");
    }

    #[test]
    fn a_blank_name_is_rejected() {
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                UserName::try_from(blank.to_owned()),
                Err(InvalidUserName::Blank)
            );
        }
    }

    #[test]
    fn the_length_limit_counts_characters_not_bytes() {
        let longest = "\u{e9}".repeat(UserName::MAX_CHARS);
        assert!(UserName::try_from(longest.clone()).is_ok());
        assert_eq!(
            UserName::try_from(longest + "x"),
            Err(InvalidUserName::TooLong)
        );
    }

    #[test]
    fn deserializing_a_name_validates_it() {
        assert!(serde_json::from_str::<UserName>(r#""Ada""#).is_ok());
        assert!(serde_json::from_str::<UserName>(r#""""#).is_err());
    }

    #[test]
    fn ids_sort_in_the_order_they_were_made() {
        let ids: Vec<UserId> = (0..100).map(|_| UserId::generate()).collect();
        assert!(ids.is_sorted());
    }
}
