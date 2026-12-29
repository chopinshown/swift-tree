use crate::git::Item;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

// Only store selection roots. A marked folder covers its collapsed descendants too.
type Marks = BTreeMap<PathBuf, Item>;

#[derive(Default)]
pub struct Selection {
    marks: Marks,
    visual: Option<RangeSelection>,
    anchor: Option<usize>,
}

struct RangeSelection {
    start: usize,
    end: usize,
    fixed: Marks,
}

fn covering<'a>(marks: &'a Marks, path: &Path) -> Option<&'a Item> {
    path.ancestors().find_map(|p| marks.get(p))
}

fn add(marks: &mut Marks, item: &Item) {
    if covering(marks, &item.path).is_some() {
        return;
    }
    if item.dir {
        let children: Vec<_> = marks
            .range(item.path.clone()..)
            .take_while(|(p, _)| p.starts_with(&item.path))
            .map(|(p, _)| p.clone())
            .collect();
        for child in children {
            marks.remove(&child);
        }
    }
    marks.insert(item.path.clone(), item.clone());
}

impl Selection {
    pub fn len(&self) -> usize {
        self.marks.len()
    }
    pub fn visual(&self) -> bool {
        self.visual.is_some()
    }
    pub fn marked(&self, item: &Item) -> bool {
        !self.marks.is_empty() && covering(&self.marks, &item.path).is_some()
    }
    pub fn has_marked_children(&self, item: &Item) -> bool {
        item.dir
            && !self.marks.is_empty()
            && self
                .marks
                .range(item.path.clone()..)
                .next()
                .is_some_and(|(p, _)| p.starts_with(&item.path))
    }
    pub fn targets(&self, current: Option<&Item>) -> Vec<Item> {
        if self.marks.is_empty() {
            current.into_iter().cloned().collect()
        } else {
            self.marks.values().cloned().collect()
        }
    }
    // Use the full list so marks under folded directories survive refreshes.
    pub fn reconcile(&mut self, items: &[Item]) {
        self.marks.retain(|path, item| {
            let Ok(i) = items.binary_search_by(|other| other.path.cmp(path)) else {
                return false;
            };
            if items[i].dir != item.dir {
                return false;
            }
            item.code = items[i].code;
            item.count = items[i].count;
            true
        });
    }

    pub fn replace(&mut self, items: &[Item]) {
        *self = Self::default();
        for item in items {
            add(&mut self.marks, item);
        }
    }
    // Structural changes invalidate row indices, but never the selected paths.
    pub fn freeze(&mut self) {
        self.visual = None;
        self.anchor = None;
    }
    pub fn toggle(&mut self, rows: &[Item], pos: usize) {
        let Some(item) = rows.get(pos) else {
            return;
        };
        self.visual = None;
        self.anchor = Some(pos);
        if let Some(root) = covering(&self.marks, &item.path) {
            let root = root.path.clone();
            self.marks.remove(&root);
            if root != item.path {
                // Split the marked ancestor into sibling subtrees along the visible path.
                for row in rows {
                    if row.path.starts_with(&root)
                        && !item.path.starts_with(&row.path)
                        && !row.path.starts_with(&item.path)
                    {
                        add(&mut self.marks, row);
                    }
                }
            }
        } else {
            add(&mut self.marks, item);
        }
    }
    pub fn toggle_visual(&mut self, rows: &[Item], pos: usize) {
        if self.visual.take().is_none() && pos < rows.len() {
            self.visual = Some(RangeSelection {
                start: pos,
                end: pos,
                fixed: self.marks.clone(),
            });
            add(&mut self.marks, &rows[pos]);
        }
        self.anchor = Some(pos);
    }
    pub fn extend(&mut self, rows: &[Item], pos: usize) {
        let Some(range) = &mut self.visual else {
            return;
        };
        let start = range.start;
        let old = std::mem::replace(&mut range.end, pos);
        // Extend in place. Rebuild on reversal so a removed folder can reveal
        // individual marks from before visual mode.
        let change = if start <= old && old <= pos {
            &rows[old..=pos]
        } else if pos <= old && old <= start {
            &rows[pos..=old]
        } else {
            self.marks.clone_from(&range.fixed);
            &rows[start.min(pos)..=start.max(pos)]
        };
        for item in change {
            add(&mut self.marks, item);
        }
    }
    pub fn click(&mut self, rows: &[Item], old: usize, pos: usize, shift: bool) {
        if shift {
            let start = self.anchor.unwrap_or(old);
            if !self.visual() {
                self.toggle_visual(rows, start);
            }
            self.extend(rows, pos);
        } else {
            self.visual = None;
            self.anchor = Some(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows() -> Vec<Item> {
        ["src", "src/a", "src/b", "src2", "z"]
            .into_iter()
            .map(|path| Item {
                path: path.into(),
                dir: path == "src",
                code: b'M',
                count: 1,
            })
            .collect()
    }
    #[test]
    fn shrink_preserves_individual_marks() {
        let rows = rows();
        let mut s = Selection::default();
        s.toggle(&rows, 4);
        s.toggle_visual(&rows, 1);
        s.extend(&rows, 3);
        assert_eq!(s.len(), 4);
        s.extend(&rows, 1);
        assert_eq!(s.len(), 2);
        assert!(s.marked(&rows[4]));
        s.freeze();
        assert_eq!(s.targets(None).len(), 2);
    }
    #[test]
    fn folder_coverage_and_exceptions() {
        let rows = rows();
        let mut s = Selection::default();
        s.replace(&rows);
        assert_eq!(s.len(), 3);
        s.toggle(&rows, 1);
        assert!(!s.marked(&rows[1]));
        assert!(s.has_marked_children(&rows[0]));
        assert!(s.marked(&rows[2]));
        s.toggle(&rows, 0);
        assert_eq!(s.len(), 3);
        s.toggle(&rows, 0);
        assert!(s.marked(&rows[3]));
        assert!(!s.marked(&rows[2]));
    }
    #[test]
    fn shift_click_uses_previous_click() {
        let rows = rows();
        let mut s = Selection::default();
        s.click(&rows, 0, 1, false);
        s.click(&rows, 1, 3, true);
        assert_eq!(s.len(), 3);
        s.click(&rows, 3, 2, true);
        assert_eq!(s.len(), 2);
    }
}
