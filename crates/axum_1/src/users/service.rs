//! Operations on the domain types.
//!
//! This layer can import `domain`, not the reverse.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use super::domain::{User, UserId, UserName};

/// The registry of users.
///
/// It lives in memory and is lost when the process stops. In hindsight I wish I had
/// just gone with Diesel and an in memory Sqlite.
///
/// A clone is a second handle to the same registry, so each request handler can own one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Users {
    // A std lock is correct here: no method holds the guard across an `.await`.
    by_id: Arc<RwLock<BTreeMap<UserId, User>>>,
}

impl Users {
    /// Registers a user with the given name and returns it with its new id.
    pub(crate) fn create(&self, name: UserName) -> User {
        let user = User {
            id: UserId::generate(),
            name,
        };
        // A poisoned lock is safe to reuse: the only write is one `insert`,
        // which cannot leave the map half updated.
        self.by_id
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user.id, user.clone());
        user
    }

    /// Returns every user, oldest first.
    pub(crate) fn list(&self) -> Vec<User> {
        self.by_id
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Returns the user with the given id, or `None` if no user has it.
    pub(crate) fn get(&self, id: UserId) -> Option<User> {
        self.by_id
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> UserName {
        UserName::try_from(text.to_owned()).unwrap()
    }

    #[test]
    fn a_created_user_can_be_fetched_by_id() {
        let users = Users::default();
        let ada = users.create(name("Ada"));
        assert_eq!(users.get(ada.id), Some(ada));
    }

    #[test]
    fn an_unknown_id_gives_none() {
        assert_eq!(Users::default().get(UserId::generate()), None);
    }

    #[test]
    fn list_returns_the_users_oldest_first() {
        let users = Users::default();
        let created: Vec<User> = ["Ada", "Grace", "Edsger"]
            .into_iter()
            .map(|text| users.create(name(text)))
            .collect();
        assert_eq!(users.list(), created);
    }

    #[test]
    fn clones_share_one_registry() {
        let users = Users::default();
        let ada = users.clone().create(name("Ada"));
        assert_eq!(users.list(), [ada]);
    }
}
