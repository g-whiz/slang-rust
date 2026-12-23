use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use super::generate::Key;
use crate::error::Result;

/// The generated kernels of one module, each under what its text depends on.
pub(crate) struct Cache<K> {
    kernels: RefCell<HashMap<Key, K>>,
    /// How many modules the session of the functions was given, failed ones
    /// included, because a session refuses a second text under one name.
    generated: Cell<u64>,
}

impl<K> Default for Cache<K> {
    fn default() -> Self {
        Self {
            kernels: RefCell::default(),
            generated: Cell::new(0),
        }
    }
}

impl<K: Clone> Cache<K> {
    /// Returns the kernel of `key`, which `create` creates at the first
    /// request from a module of the name that it gets, one that no other
    /// request gives. A failure of `create` leaves no kernel, so the next
    /// request creates it again.
    pub(super) fn get_or_create(
        &self,
        key: Key,
        create: impl FnOnce(&Key, &str) -> Result<K>,
    ) -> Result<K> {
        if let Some(kernel) = self.kernels.borrow().get(&key) {
            return Ok(kernel.clone());
        }
        let number = self.generated.get();
        self.generated.set(number + 1);
        let kernel = create(&key, &format!("slango_generated_{number}"))?;
        self.kernels.borrow_mut().insert(key, kernel.clone());
        Ok(kernel)
    }
}

#[cfg(test)]
impl<K> Cache<K> {
    /// Returns how many kernels the cache holds.
    pub(super) fn len(&self) -> usize {
        self.kernels.borrow().len()
    }
}

#[cfg(test)]
mod tests;
