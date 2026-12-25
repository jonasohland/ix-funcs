//! A bounded queue between a loop and one other thread. No function blocks.

use std::{
    marker::PhantomData,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};

use crate::exchange::swap;

struct Shared<T> {
    slots: Box<[AtomicPtr<T>]>,
    /// The objects that the loop has given back, because freeing them can take a long time.
    returned: Box<[AtomicPtr<T>]>,
    owned: PhantomData<T>,
}

unsafe impl<T: Send> Sync for Shared<T> {}

impl<T> Drop for Shared<T> {
    fn drop(&mut self) {
        self.slots.iter().chain(&self.returned).for_each(|slot| drop(swap(slot, None)));
    }
}

/// The side of the other thread.
pub(crate) struct Sender<T> {
    shared: Arc<Shared<T>>,
    sent: usize,
    collected: usize,
}

/// The side of the loop.
pub(crate) struct Receiver<T> {
    shared: Arc<Shared<T>>,
    taken: usize,
    returned: usize,
}

pub(crate) fn queue<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    let slots = || (0..capacity).map(|_| AtomicPtr::new(null_mut())).collect();
    let shared = Arc::new(Shared { slots: slots(), returned: slots(), owned: PhantomData });
    (Sender { shared: shared.clone(), sent: 0, collected: 0 }, Receiver { shared, taken: 0, returned: 0 })
}

impl<T> Sender<T> {
    /// Frees the objects that the loop has given back. Returns whether there is room for another one.
    /// The objects that the loop still has are counted, so there is always room to give them back.
    pub fn has_room(&mut self) -> bool {
        let capacity = self.shared.slots.len();
        while let Some(object) = swap(&self.shared.returned[self.collected % capacity], None) {
            drop(object);
            self.collected += 1;
        }
        self.sent - self.collected < capacity
    }

    /// Must only be called if there is room.
    pub fn send(&mut self, object: Box<T>) {
        assert!(self.has_room());
        let old = swap(&self.shared.slots[self.sent % self.shared.slots.len()], Some(object));
        debug_assert!(old.is_none());
        self.sent += 1;
    }
}

impl<T> Receiver<T> {
    pub fn take(&mut self) -> Option<Box<T>> {
        let slot = &self.shared.slots[self.taken % self.shared.slots.len()];
        // A plain load is cheaper than a swap in each tick.
        if slot.load(Ordering::Relaxed).is_null() {
            return None;
        }
        self.taken += 1;
        swap(slot, None)
    }

    pub fn give_back(&mut self, object: Box<T>) {
        let old = swap(&self.shared.returned[self.returned % self.shared.returned.len()], Some(object));
        debug_assert!(old.is_none());
        self.returned += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_objects_of_the_loop_and_frees_all() {
        let object = Arc::new(());
        let (mut sender, mut receiver) = queue(2);
        sender.send(Box::new((1, object.clone())));
        sender.send(Box::new((2, object.clone())));
        assert!(!sender.has_room());

        let first = receiver.take().unwrap();
        assert_eq!(first.0, 1);
        assert!(!sender.has_room());
        receiver.give_back(first);
        assert_eq!(Arc::strong_count(&object), 3);
        assert!(sender.has_room());
        assert_eq!(Arc::strong_count(&object), 2);

        sender.send(Box::new((3, object.clone())));
        let second = receiver.take().unwrap();
        assert_eq!(second.0, 2);
        receiver.give_back(second);
        drop((sender, receiver));
        assert_eq!(Arc::strong_count(&object), 1);
    }
}
