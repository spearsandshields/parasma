//! The order in which text of both directions stands (UAX #9).

/// UAX #9 rule L2 over the embedding levels of what stands in a line, one for each piece → the
/// visual order of the pieces, by their indices. Reverses the pieces next to each other from the
/// highest level down to the lowest odd one.
pub(crate) fn visual_order(levels: &[u8]) -> Vec<usize> {
    let n = levels.len();
    let mut order: Vec<usize> = (0..n).collect();
    if n < 2 { return order; }
    let highest = *levels.iter().max().unwrap();
    let lowest_odd = levels.iter().copied().filter(|l| l % 2 == 1).min().unwrap_or(highest + 1);
    let mut level = highest;
    while level >= lowest_odd && level >= 1 {
        let mut i = 0;
        while i < n {
            if levels[order[i]] >= level {
                let start = i;
                while i < n && levels[order[i]] >= level { i += 1; }
                order[start..i].reverse();
            } else { i += 1; }
        }
        level -= 1;
    }
    order
}
