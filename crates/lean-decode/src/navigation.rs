//! Slice neighborhood. Prefetch follows the user's active display order, not the raw file order:
//! the order is a list of positions divided into consecutive "neighborhood groups". Positions in
//! different groups are not neighbors (a different phase, echo or b-value, for example).
//! Single-part orders (an axial/sagittal/coronal stack, reverse physical order, consecutive spine
//! blocks, a radial rotation) are given as one group; the position→file mapping belongs to the
//! caller. `StudyIndex` is not copied: only the sizes are stored.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationOrder {
    groups: Vec<Range<usize>>,
    len: usize,
}

impl NavigationOrder {
    /// One consecutive stack (reverse order is this too: the positions are already in presentation
    /// order).
    pub fn linear(len: usize) -> Self {
        Self::grouped(&[len])
    }

    /// `sizes`: sizes of the consecutive groups (for example the slice count of every
    /// phase/echo/b-value). Empty groups are skipped.
    pub fn grouped(sizes: &[usize]) -> Self {
        let mut groups = Vec::new();
        let mut at = 0usize;
        for &s in sizes {
            if s > 0 {
                groups.push(at..at + s);
                at += s;
            }
        }
        Self { groups, len: at }
    }

    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn group_of(&self, pos: usize) -> Option<Range<usize>> {
        self.groups.iter().find(|g| g.contains(&pos)).cloned()
    }

    /// `k` steps from `pos` in direction `dir` (+1/−1); `None` if that leaves the group.
    pub fn offset(&self, pos: usize, dir: i8, k: usize) -> Option<usize> {
        let g = self.group_of(pos)?;
        let p = if dir >= 0 {
            pos.checked_add(k)?
        } else {
            pos.checked_sub(k)?
        };
        g.contains(&p).then_some(p)
    }
}
