//! Passes objects between a loop and other threads. No function blocks.

use std::{
    marker::PhantomData,
    ops::{Deref, DerefMut},
    ptr::null_mut,
    sync::atomic::{AtomicPtr, Ordering},
};

/// An object that can be in the list of returned objects without another allocation.
pub(crate) struct Object<T> {
    value: T,
    next: *mut Object<T>,
}

// The pointer is only used while the object is in the list.
unsafe impl<T: Send> Send for Object<T> {}

impl<T> Object<T> {
    pub fn new(value: T) -> Box<Self> {
        Box::new(Self { value, next: null_mut() })
    }
}

impl<T> Deref for Object<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Object<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

/// Holds the newest object for the loop, and a list of those that the loop has replaced. The other
/// thread frees objects, because this can take a long time.
pub(crate) struct Exchange<T> {
    incoming: AtomicPtr<Object<T>>,
    returned: AtomicPtr<Object<T>>,
    owned: PhantomData<T>,
}

unsafe impl<T: Send> Sync for Exchange<T> {}

impl<T> Default for Exchange<T> {
    fn default() -> Self {
        Self { incoming: AtomicPtr::default(), returned: AtomicPtr::default(), owned: PhantomData }
    }
}

pub(crate) fn swap<T>(slot: &AtomicPtr<T>, new: Option<Box<T>>) -> Option<Box<T>> {
    let old = slot.swap(new.map_or(null_mut(), Box::into_raw), Ordering::AcqRel);
    // Each pointer comes from a box, and the swap gives it to one thread only.
    (!old.is_null()).then(|| unsafe { Box::from_raw(old) })
}

impl<T> Exchange<T> {
    /// Returns the object that it has replaced if the loop has not taken it.
    pub fn send(&self, object: Box<Object<T>>) -> Option<Box<Object<T>>> {
        swap(&self.incoming, Some(object))
    }

    /// Frees the objects that the loop has returned, and returns their number.
    pub fn collect(&self) -> usize {
        let mut count = 0;
        self.collect_with(|object| {
            drop(object);
            count += 1;
        });
        count
    }

    /// Calls the function with each object that the loop has returned.
    pub fn collect_with(&self, mut function: impl FnMut(T)) {
        let mut first = swap(&self.returned, None);
        while let Some(object) = first {
            let Object { value, next } = *object;
            first = (!next.is_null()).then(|| unsafe { Box::from_raw(next) });
            function(value);
        }
    }

    /// Is called by the loop, or by the other thread to get an object back that the loop has not taken.
    pub fn take(&self) -> Option<Box<Object<T>>> {
        // A plain load is cheaper than a swap in each tick.
        if self.incoming.load(Ordering::Relaxed).is_null() {
            return None;
        }
        swap(&self.incoming, None)
    }

    /// Adds an object to the returned ones. Does not free anything.
    pub fn give_back(&self, object: Box<Object<T>>) {
        let object = Box::into_raw(object);
        let mut first = self.returned.load(Ordering::Relaxed);
        loop {
            unsafe { (*object).next = first };
            // The list is only changed at its start, so it is correct if it still starts with `first`.
            match self.returned.compare_exchange(first, object, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(changed) => first = changed,
            }
        }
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
        exchange.send(Object::new((1, object.clone())));
        exchange.send(Object::new((2, object.clone())));
        assert_eq!(Arc::strong_count(&object), 2);

        let taken = exchange.take().unwrap();
        assert_eq!(taken.0, 2);
        assert!(exchange.take().is_none());
        exchange.give_back(taken);
        assert_eq!(Arc::strong_count(&object), 2);
        exchange.collect();
        assert_eq!(Arc::strong_count(&object), 1);

        exchange.send(Object::new((3, object.clone())));
        drop(exchange);
        assert_eq!(Arc::strong_count(&object), 1);
    }

    #[test]
    fn the_loop_does_not_free_objects() {
        let object = Arc::new(());
        let exchange = Exchange::default();
        for count in 1..=4 {
            // As if the loop had taken the object between the two steps of `send`.
            exchange.incoming.store(Box::into_raw(Object::new(object.clone())), Ordering::Release);
            exchange.give_back(exchange.take().unwrap());
            assert_eq!(Arc::strong_count(&object), count + 1);
        }
        assert_eq!(exchange.collect(), 4);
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
                        assert!(**object > last);
                        last = **object;
                        exchange.give_back(object);
                    }
                }
            }
        });
        for value in 1..=10_000_u64 {
            exchange.collect();
            exchange.send(Object::new(value));
        }
        reader.join().unwrap();
    }
}
