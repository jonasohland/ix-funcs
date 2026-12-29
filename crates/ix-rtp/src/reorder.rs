use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Returns packets in the order of their sequence numbers. Packets with the same number are duplicates.
pub(crate) struct Reorder<T> {
    /// The position of a packet is its number modulo the length.
    packets: Vec<Option<Held<T>>>,
    count: usize,
    /// The packets in the order of their arrival. The first one is still held, and others can be returned already.
    arrivals: VecDeque<(Instant, u16)>,
    /// The number of the next packet that is returned.
    next: u16,
    /// How long a packet waits for the ones before it.
    limit: Duration,
}

struct Held<T> {
    sequence: u16,
    packet: T,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Rejected {
    /// A packet with this number was received or was reported as lost.
    Late,
    /// There is space for the packet after a call of `skip_gap`.
    Full,
    /// The number is too far away from the current one.
    Outside,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next<T> {
    Packet(T),
    /// The number of packets that are missing before the next one.
    Lost(u16),
}

const MAX_CAPACITY: usize = 1 << 14;

impl<T> Reorder<T> {
    pub fn new(capacity: usize, limit: Duration) -> Self {
        let capacity = capacity.clamp(1, MAX_CAPACITY).next_power_of_two();
        Self {
            packets: std::iter::repeat_with(|| None).take(capacity).collect(),
            count: 0,
            arrivals: VecDeque::with_capacity(capacity),
            next: 0,
            limit,
        }
    }

    pub fn set_limit(&mut self, limit: Duration) {
        self.limit = limit;
    }

    /// Removes all packets and starts at another number.
    pub fn restart(&mut self, next: u16, mut free: impl FnMut(T)) {
        if self.count > 0 {
            self.packets.iter_mut().filter_map(Option::take).for_each(|held| free(held.packet));
        }
        self.count = 0;
        self.arrivals.clear();
        self.next = next;
    }

    /// Returns the packet if it cannot be used.
    pub fn insert(&mut self, sequence: u16, arrival: Instant, packet: T) -> Result<(), (Rejected, T)> {
        let distance = usize::from(sequence.wrapping_sub(self.next));
        if distance >= self.packets.len() {
            let is_late = usize::from(self.next.wrapping_sub(sequence)) <= self.packets.len();
            let is_full = self.count > 0 && distance < 2 * self.packets.len();
            let reason = match (is_late, is_full) {
                (true, _) => Rejected::Late,
                (_, true) => Rejected::Full,
                _ => Rejected::Outside,
            };
            return Err((reason, packet));
        }
        let position = self.position(sequence);
        if self.packets[position].is_some() {
            return Err((Rejected::Late, packet));
        }
        self.packets[position] = Some(Held { sequence, packet });
        self.arrivals.push_back((arrival, sequence));
        self.count += 1;
        Ok(())
    }

    pub fn next(&mut self, now: Instant) -> Option<Next<T>> {
        if self.count == 0 {
            return None;
        }
        let position = self.position(self.next);
        if let Some(held) = self.packets[position].take() {
            self.count -= 1;
            self.next = self.next.wrapping_add(1);
            self.remove_returned_arrivals();
            return Some(Next::Packet(held.packet));
        }
        if now < self.deadline()? {
            return None;
        }
        self.skip_gap().map(Next::Lost)
    }

    /// When `next` must be called again if no other packet is received. No packet waits longer than the limit.
    pub fn deadline(&self) -> Option<Instant> {
        self.arrivals.front().map(|(arrival, _)| *arrival + self.limit)
    }

    /// Continues at the first held packet, and returns the number of packets that are missing before it.
    pub fn skip_gap(&mut self) -> Option<u16> {
        if self.count == 0 {
            return None;
        }
        let is_held = |distance: &u16| self.packets[self.position(self.next.wrapping_add(*distance))].is_some();
        let missing = (0..self.packets.len() as u16).find(is_held)?;
        self.next = self.next.wrapping_add(missing);
        Some(missing)
    }

    fn remove_returned_arrivals(&mut self) {
        while let Some((_, sequence)) = self.arrivals.front() {
            let held = self.packets[self.position(*sequence)].as_ref();
            if held.is_some_and(|held| held.sequence == *sequence) {
                return;
            }
            self.arrivals.pop_front();
        }
    }

    fn position(&self, sequence: u16) -> usize {
        usize::from(sequence) & (self.packets.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Next::*, *};

    const LIMIT: Duration = Duration::from_millis(10);

    fn create(next: u16) -> (Reorder<u16>, Instant) {
        let mut reorder = Reorder::new(8, LIMIT);
        reorder.restart(next, |_| panic!("there is no packet"));
        (reorder, Instant::now())
    }

    fn take(reorder: &mut Reorder<u16>, now: Instant) -> Vec<Next<u16>> {
        std::iter::from_fn(|| reorder.next(now)).collect()
    }

    #[test]
    fn sorts_packets_across_the_end_of_the_numbers() {
        let (mut reorder, now) = create(65_534);
        for sequence in [65_535, 1, 0] {
            reorder.insert(sequence, now, sequence).unwrap();
            assert_eq!(take(&mut reorder, now), []);
        }
        assert_eq!(reorder.insert(1, now, 7), Err((Rejected::Late, 7)));
        reorder.insert(65_534, now, 65_534).unwrap();
        assert_eq!(take(&mut reorder, now), [Packet(65_534), Packet(65_535), Packet(0), Packet(1)]);
        assert_eq!(reorder.insert(1, now, 7), Err((Rejected::Late, 7)));
        assert_eq!(reorder.deadline(), None);
    }

    #[test]
    fn reports_lost_packets_after_the_limit() {
        let (mut reorder, now) = create(65_535);
        reorder.insert(1, now, 1).unwrap();
        reorder.insert(3, now + LIMIT / 2, 3).unwrap();
        assert_eq!(reorder.deadline(), Some(now + LIMIT));
        assert_eq!(take(&mut reorder, now + LIMIT / 2), []);
        assert_eq!(take(&mut reorder, now + LIMIT), [Lost(2), Packet(1)]);
        assert_eq!(reorder.insert(0, now, 0), Err((Rejected::Late, 0)));
        assert_eq!(reorder.deadline(), Some(now + LIMIT * 3 / 2));
        reorder.insert(2, now + LIMIT, 2).unwrap();
        assert_eq!(take(&mut reorder, now + LIMIT), [Packet(2), Packet(3)]);
    }

    #[test]
    fn rejects_numbers_outside_of_the_window() {
        let (mut reorder, now) = create(100);
        assert_eq!(reorder.insert(108, now, 0), Err((Rejected::Outside, 0)));
        assert_eq!(reorder.insert(91, now, 0), Err((Rejected::Outside, 0)));
        assert_eq!(reorder.insert(92, now, 0), Err((Rejected::Late, 0)));
        reorder.insert(107, now, 107).unwrap();
        let mut removed = Vec::new();
        reorder.restart(5000, |packet| removed.push(packet));
        assert_eq!(removed, [107]);
        reorder.insert(5000, now, 1).unwrap();
        assert_eq!(take(&mut reorder, now), [Packet(1)]);
    }

    #[test]
    fn no_packet_waits_longer_than_the_limit() {
        let (mut reorder, now) = create(0);
        for (sequence, time_ms) in [(5, 0), (3, 4), (1, 9)] {
            reorder.insert(sequence, now + Duration::from_millis(time_ms), sequence).unwrap();
        }
        assert_eq!(reorder.deadline(), Some(now + LIMIT));
        assert_eq!(take(&mut reorder, now + LIMIT), [Lost(1), Packet(1), Lost(1), Packet(3), Lost(1), Packet(5)]);
        assert_eq!(reorder.deadline(), None);
    }

    #[test]
    fn makes_space_for_a_packet() {
        let (mut reorder, now) = create(65_530);
        reorder.insert(65_532, now, 1).unwrap();
        reorder.insert(0, now, 2).unwrap();
        assert_eq!(reorder.insert(3, now, 3), Err((Rejected::Full, 3)));
        assert_eq!(reorder.insert(10, now, 3), Err((Rejected::Outside, 3)));
        assert_eq!(reorder.skip_gap(), Some(2));
        assert_eq!(take(&mut reorder, now), [Packet(1)]);
        reorder.insert(3, now, 3).unwrap();
        assert_eq!(take(&mut reorder, now), []);
        assert_eq!(take(&mut reorder, now + LIMIT), [Lost(3), Packet(2), Lost(2), Packet(3)]);
        assert_eq!(reorder.skip_gap(), None);
    }
}
