use std::{hash::Hash, time::Duration};

use octara::{component_search::BitPattern, prelude::*};

/// Scope-owned incremental prefix search using the runtime's replayable clock.
#[derive(Clone, Copy)]
pub struct Typeahead(Signal<(String, Duration)>);

impl Typeahead {
    const TIMEOUT: Duration = Duration::from_millis(500);

    pub fn new(b: &mut BuildCx<'_>) -> Self {
        Self(b.signal((String::new(), Duration::ZERO)))
    }

    pub fn reset(self, w: &mut WriteCx<'_>) {
        w.set_if_changed(self.0, (String::new(), Duration::ZERO));
    }

    /// Searches ordered keys using a lowercase prefix. Repeating an initial
    /// cycles through matching keys when it cannot extend the current match.
    pub fn search<K: Clone + Eq + Hash + 'static, T: 'static>(
        self,
        w: &mut WriteCx<'_>,
        character: char,
        rows: ReadList<K, T>,
        current: Option<&K>,
        matches: impl Fn(&mut WriteCx<'_>, &K, &str) -> bool,
    ) -> Option<K> {
        self.search_in(w, character, rows, current, |w, prefix, before, after| {
            after.iter().chain(before).find(|key| matches(w, key, prefix)).cloned()
        })
    }

    pub(super) fn search_prefix<K: Clone + Eq + Hash + 'static, T: 'static>(
        self,
        w: &mut WriteCx<'_>,
        character: char,
        rows: ReadList<K, T>,
        current: Option<&K>,
        matches: impl Fn(&mut WriteCx<'_>, &K, &str, Option<&BitPattern>) -> bool,
    ) -> Option<K> {
        self.search_in(w, character, rows, current, |w, prefix, before, after| {
            let pattern = BitPattern::new(prefix);
            after.iter().chain(before).find(|key| matches(w, key, prefix, pattern.as_ref())).cloned()
        })
    }

    fn search_in<K: Clone + Eq + Hash + 'static, T: 'static>(
        self,
        w: &mut WriteCx<'_>,
        character: char,
        rows: ReadList<K, T>,
        current: Option<&K>,
        choose: impl Fn(&mut WriteCx<'_>, &str, &[K], &[K]) -> Option<K>,
    ) -> Option<K> {
        if character.is_control() {
            return None;
        }
        let now = w.now();
        let (mut prefix, last) = w.get(self.0);
        if now.saturating_sub(last) > Self::TIMEOUT {
            prefix.clear();
        }
        let initial = prefix.is_empty();
        let character: String = character.to_lowercase().collect();
        prefix.push_str(&character);
        let (keys, current) = w.read(|r| (r.keys(rows), current.and_then(|key| r.rank(rows, key))));
        let mut find = |prefix: &str, advance: bool| {
            let start = current.map_or(0, |index| index + usize::from(advance));
            let (before, after) = keys.split_at(start);
            choose(w, prefix, before, after)
        };
        let next = find(&prefix, initial);
        let next = if next.is_none() && prefix.len() > character.len() && prefix.replace(&character, "").is_empty() {
            prefix = character;
            find(&prefix, true)
        } else {
            next
        };
        w.set(self.0, (prefix, now));
        next
    }
}
