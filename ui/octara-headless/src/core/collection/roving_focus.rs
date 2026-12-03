use std::hash::Hash;

use octara::prelude::*;

/// A movement within the enabled rows of a collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigation {
    Previous,
    Next,
    First,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
    Both,
}

/// Directional navigation for mounted focus groups and keyed collections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RovingFocus {
    axis: Axis,
    wraps: bool,
    activates: bool,
}

impl RovingFocus {
    const fn new(axis: Axis) -> Self {
        Self { axis, wraps: false, activates: false }
    }

    pub const fn horizontal() -> Self {
        Self::new(Axis::Horizontal)
    }

    pub const fn vertical() -> Self {
        Self::new(Axis::Vertical)
    }

    pub const fn both() -> Self {
        Self::new(Axis::Both)
    }

    pub const fn wrap(mut self) -> Self {
        self.wraps = true;
        self
    }

    /// Activate a mounted navigation target after the target receives focus.
    pub const fn activate_on_navigation(mut self) -> Self {
        self.activates = true;
        self
    }

    /// Give a container one Tab stop and native directional focus navigation.
    pub fn group<C>(self, element: El<C>) -> El<C> {
        let group = match self.axis {
            Axis::Horizontal => FocusGroup::horizontal(),
            Axis::Vertical => FocusGroup::vertical(),
            Axis::Both => FocusGroup::both(),
        };
        let group = if self.wraps { group.wrap() } else { group };
        let group = if self.activates { group.activate_on_navigation() } else { group };
        element.focus_group(group)
    }

    /// Interpret an unmodified directional key within this orientation.
    pub fn movement(self, event: &KeyEvent) -> Option<Navigation> {
        if !event.modifiers.is_empty() {
            return None;
        }
        match event.key {
            Key::Left if self.axis != Axis::Vertical => Some(Navigation::Previous),
            Key::Right if self.axis != Axis::Vertical => Some(Navigation::Next),
            Key::Up if self.axis != Axis::Horizontal => Some(Navigation::Previous),
            Key::Down if self.axis != Axis::Horizontal => Some(Navigation::Next),
            Key::Home => Some(Navigation::First),
            Key::End => Some(Navigation::Last),
            _ => None,
        }
    }

    /// Find a target in logical row order, including rows outside the mounted viewport.
    /// Previous and next require a current row when wrapping is disabled.
    pub fn target<K: Clone + Eq + Hash + 'static, T: 'static>(
        self,
        w: &mut WriteCx<'_>,
        rows: ReadList<K, T>,
        current: Option<&K>,
        movement: Navigation,
    ) -> Option<K> {
        self.target_when(w, rows, current, movement, |_, _| true)
    }

    /// Find a target among keys accepted by the caller's interaction check.
    pub fn target_when<K: Clone + Eq + Hash + 'static, T: 'static>(
        self,
        w: &mut WriteCx<'_>,
        rows: ReadList<K, T>,
        current: Option<&K>,
        movement: Navigation,
        eligible: impl Fn(&WriteCx<'_>, &K) -> bool,
    ) -> Option<K> {
        let (len, current) = w.read(|r| (r.len(rows), current.and_then(|key| r.rank(rows, key))));
        let last = len.checked_sub(1)?;
        let backward = matches!(movement, Navigation::Previous | Navigation::Last);
        let mut index = match (movement, current) {
            (Navigation::First, _) => 0,
            (Navigation::Last, _) => last,
            (Navigation::Next, Some(index)) if index < last => index + 1,
            (Navigation::Previous, Some(index)) if index > 0 => index - 1,
            (Navigation::Next, _) if self.wraps => 0,
            (Navigation::Previous, _) if self.wraps => last,
            _ => return None,
        };
        let count = if self.wraps {
            len
        } else if backward {
            index + 1
        } else {
            len - index
        };
        (0..count).find_map(|_| {
            let key = w.read(|r| r.row(rows, index));
            index = if backward {
                index.checked_sub(1).unwrap_or(last)
            } else if index == last {
                0
            } else {
                index + 1
            };
            key.filter(|key| eligible(w, key))
        })
    }
}
