//! The clips selected on the timeline.

use audio3ditor_types::Id;

/// Selected clips in the order they were picked. The last one is the primary clip, the one the
/// Editor tab shows.
#[derive(Debug, Default, Clone)]
pub struct Selection {
    ids: Vec<Id>,
}

impl Selection {
    pub fn primary(&self) -> Option<Id> {
        self.ids.last().copied()
    }

    pub fn ids(&self) -> &[Id] {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: Id) -> bool {
        self.ids.contains(&id)
    }

    /// Selects only `id`, or nothing.
    pub fn set(&mut self, id: Option<Id>) {
        self.ids.clear();
        self.ids.extend(id);
    }

    pub fn set_all(&mut self, ids: impl IntoIterator<Item = Id>) {
        self.ids.clear();
        for id in ids {
            self.add(id);
        }
    }

    /// Adds `id`, or makes it the primary clip when it is already selected.
    pub fn add(&mut self, id: Id) {
        self.ids.retain(|&x| x != id);
        self.ids.push(id);
    }

    /// Adds `id`, or removes it when it is already selected.
    pub fn toggle(&mut self, id: Id) {
        if self.contains(id) {
            self.ids.retain(|&x| x != id);
        } else {
            self.ids.push(id);
        }
    }

    pub fn clear(&mut self) {
        self.ids.clear();
    }

    pub fn retain(&mut self, keep: impl FnMut(&Id) -> bool) {
        self.ids.retain(keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_picked_as_primary() {
        let mut s = Selection::default();
        s.set(Some(1));
        s.add(2);
        s.add(3);
        assert_eq!(s.primary(), Some(3));
        s.add(1);
        assert_eq!((s.ids(), s.primary()), (&[2, 3, 1][..], Some(1)));
        s.toggle(1);
        assert_eq!((s.len(), s.primary()), (2, Some(3)));
        s.toggle(4);
        assert!(s.contains(4));
        s.set_all([5, 6, 5]);
        assert_eq!(s.ids(), &[6, 5]);
        s.set(None);
        assert!(s.is_empty());
    }
}
