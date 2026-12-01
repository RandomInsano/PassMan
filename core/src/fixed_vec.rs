//! A vector with a compile-time capacity and no heap.

use core::fmt;

/// A push past capacity was refused; the item is handed back.
#[derive(Debug, PartialEq, Eq)]
pub struct Full<T>(pub T);

/// Up to `CAPACITY` items stored inline. It refuses to grow rather than reallocate or panic.
pub struct FixedVec<T, const CAPACITY: usize> {
    items: [Option<T>; CAPACITY],
    length: usize,
}

impl<T, const CAPACITY: usize> FixedVec<T, CAPACITY> {
    /// An empty vector.
    pub fn new() -> Self {
        Self {
            items: [const { None }; CAPACITY],
            length: 0,
        }
    }

    /// Appends `item`.
    ///
    /// # Errors
    /// Returns the item inside [`Full`] when `CAPACITY` items are already stored.
    pub fn try_push(&mut self, item: T) -> Result<(), Full<T>> {
        match self.items.get_mut(self.length) {
            Some(slot) => {
                *slot = Some(item);
                self.length = self.length.saturating_add(1);
                Ok(())
            }
            None => Err(Full(item)),
        }
    }

    /// The item at `index`, if there is one.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)?.as_ref()
    }

    /// How many items are stored.
    pub fn len(&self) -> usize {
        self.length
    }

    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

impl<T, const CAPACITY: usize> Default for FixedVec<T, CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const CAPACITY: usize> fmt::Debug for FixedVec<T, CAPACITY> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FixedVec")
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_past_capacity_is_refused_and_returns_the_item() {
        let mut vec = FixedVec::<u8, 1>::new();
        assert_eq!(vec.try_push(1), Ok(()));
        assert_eq!(vec.try_push(2), Err(Full(2)));
        assert_eq!(vec.get(0), Some(&1));
        assert_eq!(vec.len(), 1);
    }
}
