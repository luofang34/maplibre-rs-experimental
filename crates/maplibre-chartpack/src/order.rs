//! Hilbert-curve ordering of tile grids.

/// Distance of (`x`, `y`) along the Hilbert curve filling a `2^bits`-sided square.
pub fn hilbert_distance(bits: u32, mut x: u32, mut y: u32) -> u64 {
    let n = 1u32 << bits;
    let mut d = 0u64;
    let mut s = n / 2;
    while s > 0 {
        let rx = u32::from(x & s != 0);
        let ry = u32::from(y & s != 0);
        d += u64::from(s) * u64::from(s) * u64::from((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = n - 1 - x;
                y = n - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    d
}

/// Row-major positions of a `cols × rows` grid, in Hilbert-curve order.
pub fn hilbert_order(cols: u32, rows: u32) -> Vec<usize> {
    let bits = cols.max(rows).max(1).next_power_of_two().trailing_zeros();
    let mut cells: Vec<(u64, usize)> = (0..rows)
        .flat_map(|row| (0..cols).map(move |col| (row, col)))
        .map(|(row, col)| {
            (
                hilbert_distance(bits, col, row),
                row as usize * cols as usize + col as usize,
            )
        })
        .collect();
    cells.sort_unstable();
    cells.into_iter().map(|(_, at)| at).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_visits_every_cell_once_and_steps_to_neighbours_in_square_grids() {
        let order = hilbert_order(8, 8);
        let mut seen = order.clone();
        seen.sort_unstable();
        assert_eq!(seen, (0..64).collect::<Vec<_>>());
        for pair in order.windows(2) {
            let (a, b) = (pair[0] as i64, pair[1] as i64);
            let dist = ((a % 8) - (b % 8)).abs() + ((a / 8) - (b / 8)).abs();
            assert_eq!(dist, 1, "consecutive cells must be adjacent");
        }
        assert_eq!(hilbert_order(5, 3).len(), 15);
    }
}
