//! Operations on the domain types.
//!
//! This layer can import `domain`, not the reverse.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::{Arc, PoisonError, RwLock};

use thiserror::Error;

use super::domain::{PageSize, User, UserId, UserName};

/// Report that the registry has reached its user limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("{}", RegistryFull::MESSAGE)]
pub(crate) struct RegistryFull;

impl RegistryFull {
    /// The `Display` text, as a constant for a caller that needs a `&'static str`.
    pub(crate) const MESSAGE: &'static str = "the user registry is full";
}

/// One page of the list of users.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    /// The users of the page, oldest first.
    pub(crate) users: Vec<User>,
    /// The id to pass as `after` for the next page, or `None` on the last page.
    pub(crate) next: Option<UserId>,
}

/// Define an in-memory user registry.
///
/// Clones share the registry, which lives only as long as the process.
/// Users are never removed, so a limit prevents `POST /v1/users` from exhausting memory.
#[derive(Clone, Debug)]
pub(crate) struct Users {
    // A std lock is correct here: no method holds the guard across an `.await`.
    by_id: Arc<RwLock<BTreeMap<UserId, User>>>,
    limit: usize,
}

impl Default for Users {
    /// Create an empty registry that holds at most [`Users::DEFAULT_LIMIT`] users.
    fn default() -> Self {
        Self::with_limit(Self::DEFAULT_LIMIT)
    }
}

impl Users {
    /// The default limit. One user takes at most about 400 bytes, so a full registry is a few megabytes.
    pub(crate) const DEFAULT_LIMIT: usize = 10_000;

    /// Create an empty registry that holds at most `limit` users.
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            by_id: Arc::default(),
            limit,
        }
    }

    /// Register a user and return it with its new id.
    ///
    /// # Errors
    ///
    /// If the registry is full, return [`RegistryFull`].
    pub(crate) fn create(&self, name: UserName) -> Result<User, RegistryFull> {
        // A poisoned lock is safe to reuse: the only write is one `insert`,
        // which cannot leave the map half updated.
        let mut by_id = self.by_id.write().unwrap_or_else(PoisonError::into_inner);
        if by_id.len() >= self.limit {
            return Err(RegistryFull);
        }
        // The id is made under the lock, so the ids enter the map in order.
        let user = User {
            id: UserId::generate(),
            name,
        };
        by_id.insert(user.id, user.clone());
        Ok(user)
    }

    /// Return a page of users, oldest first.
    ///
    /// If `after` is absent, start at the oldest user. Otherwise, start after `after`.
    /// `after` need not identify a registered user.
    ///
    /// Users are never removed or reordered, so consecutive pages never skip or repeat a user.
    pub(crate) fn page(&self, after: Option<UserId>, size: PageSize) -> Page {
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);
        let by_id = self.by_id.read().unwrap_or_else(PoisonError::into_inner);
        let mut later = by_id.range((start, Bound::Unbounded)).map(|(_, user)| user);
        let users: Vec<User> = later.by_ref().take(size.get()).cloned().collect();
        // Only a page with a user after it names where the next one starts.
        let next = later.next().and(users.last()).map(|user| user.id);
        Page { users, next }
    }

    /// Return the user with the given id, or `None` if no user has it.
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
    use proptest::prelude::*;

    use super::*;

    fn name(text: &str) -> UserName {
        UserName::try_from(text.to_owned()).unwrap()
    }

    fn size(count: u16) -> PageSize {
        PageSize::try_from(count).unwrap()
    }

    /// Create a registry with one user per name, and return those users oldest first.
    fn registry_of<const N: usize>(names: [&str; N]) -> (Users, [User; N]) {
        let users = Users::default();
        let created = names.map(|text| users.create(name(text)).unwrap());
        (users, created)
    }

    proptest! {
        #[test]
        fn pages_give_every_user_once_and_in_order(
            count in 0_usize..120,
            sizes in proptest::collection::vec(1_u16..=50, 1..8),
        ) {
            let users = Users::default();
            let created: Vec<User> =
                (0..count).map(|_| users.create(name("Ada")).unwrap()).collect();

            let mut seen = Vec::new();
            let mut after = None;
            let mut finished = false;
            // Each page but the last has a user, so `count + 1` pages are enough.
            for limit in sizes.iter().copied().cycle().take(count + 1) {
                let page = users.page(after, size(limit));
                prop_assert!(page.users.len() <= usize::from(limit));
                seen.extend(page.users);
                // A page names a next one only when a user is left for it.
                prop_assert_eq!(page.next.is_some(), seen.len() < count);
                let Some(next) = page.next else {
                    finished = true;
                    break;
                };
                prop_assert_eq!(Some(next), seen.last().map(|user| user.id));
                after = Some(next);
            }
            prop_assert!(finished, "the pages did not end");
            prop_assert_eq!(seen, created);
        }
    }

    #[test]
    fn a_created_user_can_be_fetched_by_id() {
        let users = Users::default();
        let ada = users.create(name("Ada")).unwrap();
        assert_eq!(users.get(ada.id), Some(ada));
    }

    #[test]
    fn an_unknown_id_gives_none() {
        assert_eq!(Users::default().get(UserId::generate()), None);
    }

    #[test]
    fn a_page_returns_the_users_oldest_first() {
        let (users, created) = registry_of(["Ada", "Grace", "Edsger"]);
        let page = users.page(None, PageSize::MAX);
        assert_eq!(page.users, created);
        assert_eq!(page.next, None);
    }

    #[test]
    fn a_page_holds_at_most_its_size_and_names_the_next() {
        let (users, [ada, grace, edsger]) = registry_of(["Ada", "Grace", "Edsger"]);

        let first = users.page(None, size(2));
        assert_eq!(first.next, Some(grace.id));
        assert_eq!(first.users, [ada, grace]);

        let last = users.page(first.next, size(2));
        assert_eq!(last.users, [edsger]);
        assert_eq!(last.next, None);
    }

    #[test]
    fn a_page_that_ends_at_the_newest_user_names_no_next() {
        let (users, created) = registry_of(["Ada", "Grace"]);
        let page = users.page(None, size(2));
        assert_eq!(page.users, created);
        assert_eq!(page.next, None);
    }

    #[test]
    fn a_page_after_the_newest_user_is_empty() {
        let (users, [ada]) = registry_of(["Ada"]);
        let page = users.page(Some(ada.id), PageSize::MAX);
        assert_eq!(page.users, []);
        assert_eq!(page.next, None);
    }

    #[test]
    fn a_user_created_between_two_pages_is_in_a_later_page() {
        let (users, [ada, grace]) = registry_of(["Ada", "Grace"]);
        let first = users.page(None, size(1));
        assert_eq!(first.users, [ada]);

        let edsger = users.create(name("Edsger")).unwrap();
        let rest = users.page(first.next, PageSize::MAX);
        assert_eq!(rest.users, [grace, edsger]);
    }

    #[test]
    fn clones_share_one_registry() {
        let users = Users::default();
        let ada = users.clone().create(name("Ada")).unwrap();
        assert_eq!(users.page(None, PageSize::MAX).users, [ada]);
    }

    #[test]
    fn a_full_registry_refuses_a_new_user_and_keeps_the_others() {
        let users = Users::with_limit(1);
        let ada = users.create(name("Ada")).unwrap();
        assert_eq!(users.create(name("Grace")), Err(RegistryFull));
        assert_eq!(users.page(None, PageSize::MAX).users, [ada]);
    }
}
