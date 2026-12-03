//! Fixed-capacity rolling history, oldest first.

use std::collections::VecDeque;

pub struct Ring<T> {
    items: VecDeque<T>,
    cap: usize,
}

impl<T> Ring<T> {
    pub const fn new(cap: usize) -> Self {
        Self { items: VecDeque::new(), cap }
    }

    pub fn push(&mut self, item: T) {
        if self.cap == 0 {
            return;
        }
        while self.items.len() >= self.cap {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::Ring;

    #[test]
    fn the_ring_drops_the_oldest_item_when_full() {
        let mut ring = Ring::new(3);
        for value in 1..=5 {
            ring.push(value);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![3, 4, 5]);
    }

    #[test]
    fn a_zero_capacity_ring_stays_empty() {
        let mut ring = Ring::new(0);
        ring.push(1);
        assert_eq!(ring.len(), 0);
    }
}
