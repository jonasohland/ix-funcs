//! Passes objects between a loop and other threads. No function blocks.

use std::{
    marker::PhantomData,
    ptr::null_mut,
    sync::atomic::{AtomicPtr, Ordering},
};

/// Holds the newest object for the loop, and the last one that the loop has replaced. The other
/// thread frees objects, because this can take a long time.
pub(crate) struct Exchange<T> {
    incoming: AtomicPtr<T>,
    returned: AtomicPtr<T>,
    owned: PhantomData<T>,
}

unsafe impl<T: Send> Sync for Exchange<T> {}

impl<T> Default for Exchange<T> {
    fn default() -> Self {
        Self { incoming: AtomicPtr::default(), returned: AtomicPtr::default(), owned: PhantomData }
    }
}

fn swap<T>(slot: &AtomicPtr<T>, new: Option<Box<T>>) -> Option<Box<T>> {
    let old = slot.swap(new.map_or(null_mut(), Box::into_raw), Ordering::AcqRel);
    // Each pointer comes from a box, and the swap gives it to one thread only.
    (!old.is_null()).then(|| unsafe { Box::from_raw(old) })
}

impl<T> Exchange<T> {
    /// Replaces an object that the loop has not taken yet.
    pub fn send(&self, object: Box<T>) {
        self.collect();
        drop(swap(&self.incoming, Some(object)));
    }

    /// Frees the object that the loop has returned.
    pub fn collect(&self) {
        drop(swap(&self.returned, None));
    }

    pub fn take(&self) -> Option<Box<T>> {
        // A plain load is cheaper than a swap in each tick.
        if self.incoming.load(Ordering::Relaxed).is_null() {
            return None;
        }
        swap(&self.incoming, None)
    }

    /// Called by the loop. The object before this one is freed here if nobody has collected it.
    pub fn give_back(&self, object: Box<T>) {
        drop(swap(&self.returned, Some(object)));
    }
}

impl<T> Drop for Exchange<T> {
    fn drop(&mut self) {
        drop(swap(&self.incoming, None));
        self.collect();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn keeps_the_newest_object_and_frees_all() {
        let object = Arc::new(());
        let exchange = Exchange::default();
        exchange.send(Box::new((1, object.clone())));
        exchange.send(Box::new((2, object.clone())));
        assert_eq!(Arc::strong_count(&object), 2);

        let taken = exchange.take().unwrap();
        assert_eq!(taken.0, 2);
        assert!(exchange.take().is_none());
        exchange.give_back(taken);
        assert_eq!(Arc::strong_count(&object), 2);
        exchange.collect();
        assert_eq!(Arc::strong_count(&object), 1);

        exchange.send(Box::new((3, object.clone())));
        drop(exchange);
        assert_eq!(Arc::strong_count(&object), 1);
    }

    #[test]
    fn works_with_two_threads() {
        let exchange = Arc::new(Exchange::default());
        let reader = std::thread::spawn({
            let exchange = exchange.clone();
            move || {
                let mut last = 0;
                while last < 10_000 {
                    if let Some(object) = exchange.take() {
                        assert!(*object > last);
                        last = *object;
                        exchange.give_back(object);
                    }
                }
            }
        });
        for value in 1..=10_000_u64 {
            exchange.send(Box::new(value));
        }
        reader.join().unwrap();
    }
}
