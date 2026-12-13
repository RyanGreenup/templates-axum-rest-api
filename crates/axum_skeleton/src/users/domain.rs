//! Define the user registry's domain types.
//!
//! This is the lowest layer and imports no other `users` layer.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;
use uuid::Uuid;

/// Identify one user.
///
/// Version 7 UUIDs sort by creation time. A map keyed by `UserId` lists users oldest first.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
// Keep the internal doc comment out of the public schema description.
#[schema(description = "Identifies one user. Ids sort by creation time.")]
pub(crate) struct UserId(Uuid);

impl UserId {
    /// Generate an id that sorts after every id this process made before.
    pub(crate) fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Define a validated user name.
///
/// [`TryFrom<String>`] validates construction, and `serde` deserializes through it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
// The schema cannot read `MAX_CHARS`. A test keeps the two numbers equal.
#[schema(
    description = "The name of a user. It must not be blank, must not start or \
        end with white space, and must not contain control characters.",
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
        // A name of only white space and invisible characters shows as nothing.
        if name.chars().all(|c| c.is_whitespace() || is_invisible(c)) {
            return Err(InvalidUserName::Blank);
        }
        // Reject surrounding whitespace so the stored name matches the client's
        // string and the schema counts the same characters.
        if name.trim().len() != name.len() {
            return Err(InvalidUserName::SurroundingSpace);
        }
        // Control characters can corrupt logs and terminals. Some scripts need
        // invisible format characters, so clients must handle them. A name with
        // only invisible or whitespace characters is rejected as blank.
        if name.chars().any(char::is_control) {
            return Err(InvalidUserName::ControlCharacter);
        }
        if name.chars().count() > Self::MAX_CHARS {
            return Err(InvalidUserName::TooLong);
        }
        Ok(Self(name))
    }
}

/// Check whether `c` is a known invisible, non-whitespace character.
///
/// This covers common characters, not every Unicode format character.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        // Soft hyphen, Arabic letter mark, Mongolian vowel separator.
        '\u{ad}' | '\u{61c}' | '\u{180e}'
        // Zero-width space, non-joiner and joiner, and the direction marks.
        | '\u{200b}'..='\u{200f}'
        // The direction embeddings and overrides.
        | '\u{202a}'..='\u{202e}'
        // Word joiner, the invisible operators and the direction isolates.
        | '\u{2060}'..='\u{206f}'
        // The Hangul fillers.
        | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
        // Byte order mark.
        | '\u{feff}'
    )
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
    #[error("user name must not start or end with white space")]
    SurroundingSpace,
    #[error("user name must not contain control characters")]
    ControlCharacter,
    #[error("user name must have at most {} characters", UserName::MAX_CHARS)]
    TooLong,
}

/// A registered user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct User {
    pub(crate) id: UserId,
    pub(crate) name: UserName,
}

/// Define a validated maximum number of users in a page.
///
/// [`PageSize::MAX`] bounds response memory and is part of the budget in
/// `deploy/k8s/deployment.yaml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(try_from = "u16")]
// The schema cannot read `MAX`. A test keeps the two numbers equal.
#[schema(
    description = "The largest number of users in one page.",
    minimum = 1,
    maximum = 50
)]
pub(crate) struct PageSize(u16);

impl PageSize {
    /// The maximum page size and the default when a request omits it.
    pub(crate) const MAX: Self = Self(50);

    /// The size as a count of users.
    pub(crate) fn get(self) -> usize {
        usize::from(self.0)
    }
}

impl Default for PageSize {
    fn default() -> Self {
        Self::MAX
    }
}

impl TryFrom<u16> for PageSize {
    type Error = InvalidPageSize;

    fn try_from(size: u16) -> Result<Self, Self::Error> {
        if (1..=Self::MAX.0).contains(&size) {
            Ok(Self(size))
        } else {
            Err(InvalidPageSize)
        }
    }
}

/// The number is not a [`PageSize`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("page size must be from 1 to {}", PageSize::MAX.0)]
pub(crate) struct InvalidPageSize;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use utoipa::PartialSchema;

    use super::*;
    use crate::test_support::text_with_edge_cases;

    /// Generate candidate names, including names that exceed the length limit.
    fn candidate() -> impl Strategy<Value = String> {
        text_with_edge_cases(UserName::MAX_CHARS + 8)
    }

    // The examples below show one rule each. These properties check all of them together.
    proptest! {
        #[test]
        fn a_name_that_exists_keeps_every_rule(text in candidate()) {
            let Ok(name) = UserName::try_from(text.clone()) else {
                return Ok(());
            };
            let stored = String::from(name);
            prop_assert_eq!(&stored, &text, "the name is stored as it was sent");
            prop_assert!(stored.chars().count() <= UserName::MAX_CHARS);
            prop_assert!(!stored.starts_with(char::is_whitespace));
            prop_assert!(!stored.ends_with(char::is_whitespace));
            prop_assert!(!stored.chars().any(char::is_control));
            prop_assert!(stored.chars().any(|c| !c.is_whitespace() && !is_invisible(c)));
        }

        #[test]
        fn serde_builds_a_name_by_the_same_rules(text in candidate()) {
            let direct = UserName::try_from(text.clone()).ok();
            let through_serde =
                serde_json::from_value::<UserName>(serde_json::Value::String(text)).ok();
            prop_assert_eq!(direct, through_serde);
        }

        #[test]
        fn a_name_that_exists_fits_its_schema(text in candidate()) {
            let Ok(name) = UserName::try_from(text) else {
                return Ok(());
            };
            // JSON Schema counts a length in characters, as `MAX_CHARS` does.
            let schema = serde_json::to_value(UserName::schema()).unwrap();
            let chars = u64::try_from(String::from(name).chars().count()).unwrap();
            prop_assert!(chars >= schema["minLength"].as_u64().unwrap());
            prop_assert!(chars <= schema["maxLength"].as_u64().unwrap());
        }
    }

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
    fn a_name_with_nothing_visible_is_blank() {
        for name in [
            "\u{200b}",
            "\u{200d}\u{feff}",
            "\u{202e}\u{2060}",
            "\u{200b} \u{200b}",
        ] {
            assert_eq!(
                UserName::try_from(name.to_owned()),
                Err(InvalidUserName::Blank),
                "{name:?}"
            );
        }
    }

    #[test]
    fn an_invisible_character_next_to_a_visible_one_is_kept() {
        // A zero-width non-joiner between two Persian letters.
        let name = "\u{645}\u{6cc}\u{200c}\u{62e}".to_owned();
        assert_eq!(UserName::try_from(name.clone()).map(String::from), Ok(name));
    }

    #[test]
    fn white_space_around_a_name_is_rejected() {
        for name in [" Ada", "Ada ", "  Ada Lovelace\n", "\tAda"] {
            assert_eq!(
                UserName::try_from(name.to_owned()),
                Err(InvalidUserName::SurroundingSpace),
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_control_character_in_a_name_is_rejected() {
        for name in ["Ada\0", "Ada\nLovelace", "A\u{1b}[31mda"] {
            assert_eq!(
                UserName::try_from(name.to_owned()),
                Err(InvalidUserName::ControlCharacter),
                "{name:?}"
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

    #[test]
    fn a_page_size_is_from_one_to_the_maximum() {
        let max = u16::try_from(PageSize::MAX.get()).unwrap();
        assert_eq!(PageSize::try_from(1).map(PageSize::get), Ok(1));
        assert_eq!(PageSize::try_from(max), Ok(PageSize::MAX));
        assert_eq!(PageSize::try_from(0), Err(InvalidPageSize));
        assert_eq!(PageSize::try_from(max + 1), Err(InvalidPageSize));
    }

    #[test]
    fn the_default_page_size_is_the_maximum() {
        assert_eq!(PageSize::default(), PageSize::MAX);
    }
}
