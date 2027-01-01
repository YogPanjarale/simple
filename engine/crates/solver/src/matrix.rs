//! Linear equations. Most of a circuit is linear and stays as it is while the search for the
//! working points goes on, so [`Equations`] takes all linear unknowns out once and leaves a small
//! [`Dense`] rest for the search. Most islands are small, and dense is fast enough. Those with a
//! supply, and boards joined by cables, are larger, with a handful of entries in each row: there
//! the order of elimination is chosen to keep it so, and kept from one solution to the next.
//! There the factors are also stored packed, and those of values met before are used again.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::Arc;

/// A pivot this small against its column has lost all but about three digits
/// to rounding, as f64 carries 16. Better no answer than that one.
const SMALLEST_PIVOT: f64 = 1e-13;

/// Share of the largest cell in its column that a pivot of the linear part must have. Own choice:
/// it costs at most three digits. What fails here waits for the rest, where all rows can serve.
const GOOD_PIVOT: f64 = 1e-3;

/// From this many unknowns on the equations are treated as sparse. Own choice, measured: the
/// main island of a small board has about 50, and is solved twice as fast this way.
const LARGE: usize = 24;

/// Most factorisations of large equations that are kept. Own choice: some megabytes.
const KEPT: usize = 512;

/// What the matrix depends on: the values of the elements, the span and the shunt.
pub(crate) type Key = (u64, u64, u64);

#[derive(Clone, Default)]
pub(crate) struct Equations {
    size: usize,
    /// Row by row. After `reduce` of small equations it also holds the factors.
    cells: Vec<f64>,
    right: Vec<f64>,
    /// Order in which rows and columns are taken out; the first `done` of them are.
    rows: Vec<usize>,
    columns: Vec<usize>,
    done: usize,
    /// What is left, before the search adds its tangents.
    left: Vec<f64>,
    /// Largest cell of each column that is left, as it was at the beginning.
    left_largest: Vec<f64>,
    pub rest: Dense,
    solution: Vec<f64>,
    /// Of large equations only, see `Sparse`: the order, the factors in use and those kept.
    sparse: Sparse,
    factor: Option<Arc<Factor>>,
    kept: HashMap<Key, (Arc<Factor>, Vec<u64>)>,
    work: Vec<f64>,
}

/// Which cells may hold something, and how the elimination went the last time.
#[derive(Clone, Default)]
struct Sparse {
    /// By cell, and the list of those that are set: written to, or filled in.
    used: Vec<bool>,
    cells: Vec<usize>,
    /// The order below still covers all cells and the same curved unknowns.
    ordered: bool,
    curved: Vec<usize>,
    /// For each pivot, the rows below it and the columns beside it that have a cell. Both as
    /// one list, with the end of each pivot's part.
    below: Vec<usize>,
    below_end: Vec<usize>,
    beside: Vec<usize>,
    beside_end: Vec<usize>,
    largest: Vec<f64>,
    program: Option<Arc<Program>>,
}

/// The elimination in one order, on the cells that may hold something, packed into a list.
struct Program {
    rows: Vec<usize>,
    columns: Vec<usize>,
    done: usize,
    /// By place in the packed list: the cell it stands for.
    cells: Vec<usize>,
    /// By pivot, its place.
    pivot: Vec<usize>,
    /// Place and row of the cells below each pivot, place and column of those beside it.
    below: Vec<(usize, usize)>,
    below_end: Vec<usize>,
    beside: Vec<(usize, usize)>,
    beside_end: Vec<usize>,
    /// For each pivot, row below and column beside, the place that changes.
    targets: Vec<usize>,
    /// Which cells of what is left have a place, and which place.
    left: Vec<(usize, usize)>,
}

/// The factors of one matrix.
struct Factor {
    program: Arc<Program>,
    values: Vec<f64>,
    left: Vec<f64>,
    left_largest: Vec<f64>,
}

impl Program {
    fn part<'a, T>(list: &'a [T], ends: &[usize], k: usize) -> &'a [T] {
        &list[if k == 0 { 0 } else { ends[k - 1] }..ends[k]]
    }

    fn new(n: usize, sparse: &Sparse, rows: &[usize], columns: &[usize], done: usize) -> Self {
        let cells = sparse.cells.clone();
        let mut place = vec![usize::MAX; n * n];
        for (at, &cell) in cells.iter().enumerate() {
            place[cell] = at;
        }
        let pivot = (0..done).map(|k| place[rows[k] * n + columns[k]]).collect();
        let (mut below, mut beside, mut targets) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..done {
            let under = Sparse::part(&sparse.below, &sparse.below_end, k);
            let across = Sparse::part(&sparse.beside, &sparse.beside_end, k);
            below.extend(under.iter().map(|&row| (place[row * n + columns[k]], row)));
            beside.extend(across.iter().map(|&column| (place[rows[k] * n + column], column)));
            for &row in under {
                targets.extend(across.iter().map(|&column| place[row * n + column]));
            }
        }
        let mut left = Vec::new();
        for (i, &row) in rows[done..].iter().enumerate() {
            for (j, &column) in columns[done..].iter().enumerate() {
                let at = place[row * n + column];
                if at != usize::MAX {
                    left.push((i * (n - done) + j, at));
                }
            }
        }
        Program {
            rows: rows.to_vec(),
            columns: columns.to_vec(),
            done,
            cells,
            pivot,
            below,
            below_end: sparse.below_end.clone(),
            beside,
            beside_end: sparse.beside_end.clone(),
            targets,
            left,
        }
    }

    /// The elimination on the values in their places. False if a pivot is not good any more.
    fn run(&self, values: &mut [f64], largest: &[f64]) -> bool {
        let mut target = 0;
        for k in 0..self.done {
            let pivot = values[self.pivot[k]];
            let below = Self::part(&self.below, &self.below_end, k);
            let above_all = below
                .iter()
                .fold(pivot.abs(), |max, &(at, _)| max.max(values[at].abs()));
            if pivot.abs() < GOOD_PIVOT * above_all || pivot.abs() <= SMALLEST_PIVOT * largest[self.columns[k]] {
                return false;
            }
            let beside = Self::part(&self.beside, &self.beside_end, k);
            for &(at, _) in below {
                let factor = values[at] / pivot;
                if factor != 0.0 {
                    for (&(from, _), &to) in beside.iter().zip(&self.targets[target..]) {
                        values[to] -= factor * values[from];
                    }
                }
                target += beside.len();
                values[at] = factor;
            }
        }
        true
    }

    fn left(&self, values: &[f64], size: usize) -> Vec<f64> {
        let mut left = vec![0.0; (size - self.done) * (size - self.done)];
        for &(place, at) in &self.left {
            left[place] = values[at];
        }
        left
    }
}

impl Sparse {
    fn part<'a>(list: &'a [usize], ends: &[usize], k: usize) -> &'a [usize] {
        &list[if k == 0 { 0 } else { ends[k - 1] }..ends[k]]
    }

    fn mark(&mut self, cell: usize) -> bool {
        let new = !std::mem::replace(&mut self.used[cell], true);
        if new {
            self.cells.push(cell);
        }
        new
    }
}

impl Equations {
    pub fn clear(&mut self, size: usize) {
        let again = size >= LARGE && self.size == size && self.sparse.used.len() == size * size;
        self.size = size;
        if again {
            for &cell in &self.sparse.cells {
                self.cells[cell] = 0.0;
            }
        } else {
            refill(&mut self.cells, size * size);
            self.sparse = Sparse::default();
            if size >= LARGE {
                self.sparse.used.resize(size * size, false);
            }
        }
        self.clear_right();
    }

    /// Forgets all kept factorisations: the unknowns are others now.
    pub fn forget(&mut self) {
        self.kept.clear();
        self.factor = None;
        self.sparse.program = None;
        self.sparse.ordered = false;
    }

    /// Takes the factors of this matrix, if they are kept, and clears the right side. Another
    /// matrix under the same key, one with other values, is not taken.
    pub fn recall(&mut self, key: &Key, values: &[u64]) -> bool {
        let Some((factor, _)) = self.kept.get(key).filter(|(_, of)| of == values) else {
            return false;
        };
        self.done = factor.program.done;
        self.factor = Some(factor.clone());
        self.clear_right();
        true
    }

    /// Keeps the factors that `reduce` made last under this key.
    pub fn keep(&mut self, key: Key, values: &[u64]) {
        if let Some(factor) = &self.factor {
            if self.kept.len() >= KEPT {
                self.kept.clear();
            }
            self.kept.insert(key, (factor.clone(), values.to_vec()));
        }
    }

    pub fn clear_right(&mut self) {
        refill(&mut self.right, self.size);
    }

    pub fn add(&mut self, row: usize, column: usize, value: f64) {
        let cell = row * self.size + column;
        self.cells[cell] += value;
        if self.size >= LARGE && self.sparse.mark(cell) {
            self.sparse.ordered = false;
        }
    }

    pub fn add_right(&mut self, row: usize, value: f64) {
        self.right[row] += value;
    }

    /// Takes out all unknowns but the `curved` ones, by Gaussian elimination.
    pub fn reduce(&mut self, curved: &[usize]) {
        if self.size >= LARGE {
            return self.reduce_sparse(curved);
        }
        let n = self.size;
        let mut largest = vec![0.0; n];
        for (cell, value) in self.cells.iter().enumerate() {
            largest[cell % n] = value.abs().max(largest[cell % n]);
        }
        self.columns.clear();
        self.columns.extend((0..n).filter(|unknown| !curved.contains(unknown)));
        let linear = self.columns.len();
        self.columns.extend(curved);
        self.rows.clone_from(&self.columns);

        self.done = 0;
        let mut end = linear;
        while self.done < end {
            if self.take_out(self.done, linear, &largest) {
                self.done += 1;
            } else {
                end -= 1;
                self.columns.swap(self.done, end);
            }
        }

        let columns = &self.columns[self.done..];
        self.left.clear();
        for row in &self.rows[self.done..] {
            self.left
                .extend(columns.iter().map(|column| self.cells[row * n + column]));
        }
        self.left_largest.clear();
        self.left_largest.extend(columns.iter().map(|&column| largest[column]));
    }

    fn reduce_sparse(&mut self, curved: &[usize]) {
        let n = self.size;
        let sparse = &mut self.sparse;
        refill(&mut sparse.largest, n);
        for &cell in &sparse.cells {
            let largest = &mut sparse.largest[cell % n];
            *largest = self.cells[cell].abs().max(*largest);
        }
        let again = (sparse.ordered && sparse.curved == curved)
            .then(|| sparse.program.clone())
            .flatten()
            .and_then(|program| {
                self.work.clear();
                self.work.extend(program.cells.iter().map(|&cell| self.cells[cell]));
                program
                    .run(&mut self.work, &sparse.largest)
                    .then(|| (program, self.work.clone()))
            });
        let (program, values) = again.unwrap_or_else(|| {
            // This leaves the factors in the cells themselves.
            self.order(curved);
            let program = Arc::new(Program::new(n, &self.sparse, &self.rows, &self.columns, self.done));
            self.sparse.program = Some(program.clone());
            let values = program.cells.iter().map(|&cell| self.cells[cell]).collect();
            (program, values)
        });
        self.done = program.done;
        let left = program.left(&values, n);
        let left_largest = (program.columns[self.done..].iter())
            .map(|&column| self.sparse.largest[column])
            .collect();
        self.factor = Some(Arc::new(Factor {
            program,
            values,
            left,
            left_largest,
        }));
    }

    /// Eliminates and finds the order on the way: always the column with the fewest cells, and
    /// for it the row with the fewest among those with a good pivot (after Markowitz, "The
    /// elimination form of the inverse", Management Science 3, 1957).
    fn order(&mut self, curved: &[usize]) {
        let n = self.size;
        let sparse = &mut self.sparse;
        let mut is_curved = vec![false; n];
        curved.iter().for_each(|&unknown| is_curved[unknown] = true);
        let (mut in_row, mut in_column) = (vec![Vec::new(); n], vec![Vec::new(); n]);
        for &cell in &sparse.cells {
            in_row[cell / n].push(cell % n);
            in_column[cell % n].push(cell / n);
        }
        sparse.below.clear();
        sparse.below_end.clear();
        sparse.beside.clear();
        sparse.beside_end.clear();
        self.rows.clear();
        self.columns.clear();
        let (mut row_done, mut column_done) = (vec![false; n], vec![false; n]);
        // Columns by their number of cells; one that has changed is queued again.
        let mut queue: BinaryHeap<Reverse<(usize, usize)>> = (0..n)
            .filter(|&column| !is_curved[column])
            .map(|column| Reverse((in_column[column].len(), column)))
            .collect();
        while let Some(Reverse((count, column))) = queue.pop() {
            if is_curved[column] || column_done[column] || count != in_column[column].len() {
                continue;
            }
            let above_all = in_column[column]
                .iter()
                .fold(0.0, |max: f64, &row| max.max(self.cells[row * n + column].abs()));
            let good = |&row: &usize| {
                let value = self.cells[row * n + column].abs();
                !is_curved[row] && value >= GOOD_PIVOT * above_all && value > SMALLEST_PIVOT * sparse.largest[column]
            };
            // Without one it waits for the rest, until a change of the column offers another.
            let pivot = in_column[column].iter().copied().filter(good);
            let Some(pivot) = pivot.min_by_key(|&row| (in_row[row].len(), row)) else {
                continue;
            };
            (row_done[pivot], column_done[column]) = (true, true);
            self.rows.push(pivot);
            self.columns.push(column);
            let beside: Vec<usize> = in_row[pivot].iter().copied().filter(|&other| other != column).collect();
            let below: Vec<usize> = in_column[column].iter().copied().filter(|&row| row != pivot).collect();
            for &other in &beside {
                in_column[other].retain(|&row| row != pivot);
            }
            for &row in &below {
                in_row[row].retain(|&other| other != column);
                let factor = self.cells[row * n + column] / self.cells[pivot * n + column];
                for &other in &beside {
                    if sparse.mark(row * n + other) {
                        in_row[row].push(other);
                        in_column[other].push(row);
                    }
                    self.cells[row * n + other] -= factor * self.cells[pivot * n + other];
                }
                self.cells[row * n + column] = factor;
            }
            for &other in &beside {
                queue.push(Reverse((in_column[other].len(), other)));
            }
            sparse.below.extend(below);
            sparse.below_end.push(sparse.below.len());
            sparse.beside.extend(beside);
            sparse.beside_end.push(sparse.beside.len());
        }
        self.done = self.rows.len();
        // What is left, the curved unknowns last, rows and columns alike.
        self.rows
            .extend((0..n).filter(|&row| !row_done[row] && !is_curved[row]));
        self.columns
            .extend((0..n).filter(|&column| !column_done[column] && !is_curved[column]));
        self.rows.extend(curved);
        self.columns.extend(curved);
        sparse.ordered = true;
        sparse.curved.clear();
        sparse.curved.extend(curved);
    }

    /// Takes out the column at place `k` with one of the rows before `linear`.
    /// False if none of them has a good pivot.
    fn take_out(&mut self, k: usize, linear: usize, largest: &[f64]) -> bool {
        let n = self.size;
        let column = self.columns[k];
        let cell = |place: usize| self.cells[self.rows[place] * n + column].abs();
        let best = (k..linear).fold(k, |best, place| if cell(place) > cell(best) { place } else { best });
        let above_all = (linear..n).fold(cell(best), |max, place| max.max(cell(place)));
        if cell(best) < GOOD_PIVOT * above_all || cell(best) <= SMALLEST_PIVOT * largest[column] {
            return false;
        }
        self.rows.swap(k, best);
        let pivot_row = self.rows[k] * n;
        for &row in &self.rows[k + 1..] {
            let factor = self.cells[row * n + column] / self.cells[pivot_row + column];
            if factor != 0.0 {
                for other in &self.columns[k + 1..] {
                    self.cells[row * n + other] -= factor * self.cells[pivot_row + other];
                }
            }
            self.cells[row * n + column] = factor;
        }
        true
    }

    /// Takes the linear unknowns out of the right side, too.
    pub fn reduce_right(&mut self) {
        if self.size >= LARGE {
            let factor = self.factor.as_ref().expect("reduced");
            let program = &factor.program;
            for k in 0..self.done {
                let value = self.right[program.rows[k]];
                if value != 0.0 {
                    for &(at, row) in Program::part(&program.below, &program.below_end, k) {
                        self.right[row] -= factor.values[at] * value;
                    }
                }
            }
            return;
        }
        for k in 0..self.done {
            let value = self.right[self.rows[k]];
            if value != 0.0 {
                for &row in &self.rows[k + 1..] {
                    self.right[row] -= self.cells[row * self.size + self.columns[k]] * value;
                }
            }
        }
    }

    /// Fills `rest` with what the linear unknowns left over. The curved unknowns are its last
    /// ones, in the order that `reduce` was given.
    pub fn start_rest(&mut self) {
        let rest = &mut self.rest;
        rest.size = self.size - self.done;
        let (rows, left, largest) = match &self.factor {
            Some(factor) if self.size >= LARGE => (&factor.program.rows, &factor.left, &factor.left_largest),
            _ => (&self.rows, &self.left, &self.left_largest),
        };
        rest.cells.clone_from(left);
        rest.largest.clone_from(largest);
        rest.right.clear();
        rest.right.extend(rows[self.done..].iter().map(|&row| self.right[row]));
    }

    /// The unknown that has this place in `rest`.
    pub fn unknown(&self, place: usize) -> usize {
        match &self.factor {
            Some(factor) if self.size >= LARGE => factor.program.columns[self.done + place],
            _ => self.columns[self.done + place],
        }
    }

    /// All unknowns, once `rest` is solved.
    pub fn finish(&mut self) -> &[f64] {
        let n = self.size;
        self.solution.resize(n, 0.0);
        let columns = match &self.factor {
            Some(factor) if n >= LARGE => &factor.program.columns,
            _ => &self.columns,
        };
        for (&column, value) in columns[self.done..].iter().zip(&self.rest.right) {
            self.solution[column] = *value;
        }
        if n >= LARGE {
            let factor = self.factor.as_ref().expect("reduced");
            let program = &factor.program;
            for k in (0..self.done).rev() {
                let beside = Program::part(&program.beside, &program.beside_end, k);
                let known: f64 = (beside.iter())
                    .map(|&(at, column)| factor.values[at] * self.solution[column])
                    .sum();
                self.solution[program.columns[k]] =
                    (self.right[program.rows[k]] - known) / factor.values[program.pivot[k]];
            }
            return &self.solution;
        }
        for k in (0..self.done).rev() {
            let row = self.rows[k];
            let cells = &self.cells[row * n..(row + 1) * n];
            let known: f64 = (self.columns[k + 1..].iter())
                .map(|&column| cells[column] * self.solution[column])
                .sum();
            self.solution[self.columns[k]] = (self.right[row] - known) / cells[self.columns[k]];
        }
        &self.solution
    }
}

#[derive(Clone, Default)]
pub(crate) struct Dense {
    pub size: usize,
    cells: Vec<f64>,
    right: Vec<f64>,
    /// By column, the size against which a pivot must not vanish.
    largest: Vec<f64>,
}

impl Dense {
    pub fn add(&mut self, row: usize, column: usize, value: f64) {
        self.cells[row * self.size + column] += value;
    }

    pub fn add_right(&mut self, row: usize, value: f64) {
        self.right[row] += value;
    }

    /// Gaussian elimination with row exchange. Destroys the matrix. Fails with
    /// the number of the unknown that the equations leave open.
    pub fn solve(&mut self) -> Result<&[f64], usize> {
        let n = self.size;
        for row in self.cells.chunks_exact(n.max(1)) {
            for (largest, value) in self.largest.iter_mut().zip(row) {
                *largest = value.abs().max(*largest);
            }
        }
        for k in 0..n {
            let mut best = k;
            for row in k + 1..n {
                if self.cells[row * n + k].abs() > self.cells[best * n + k].abs() {
                    best = row;
                }
            }
            if self.cells[best * n + k].abs() <= SMALLEST_PIVOT * self.largest[k] {
                return Err(k);
            }
            if best != k {
                for column in k..n {
                    self.cells.swap(k * n + column, best * n + column);
                }
                self.right.swap(k, best);
            }
            let (above, below) = self.cells.split_at_mut((k + 1) * n);
            let pivot = above[k * n + k];
            let beside = &above[k * n + k + 1..];
            for (offset, row) in below.chunks_exact_mut(n).enumerate() {
                let factor = row[k] / pivot;
                if factor != 0.0 {
                    // Pairs instead of places: nothing to check, so several at once.
                    for (cell, from) in row[k + 1..].iter_mut().zip(beside) {
                        *cell -= factor * from;
                    }
                    self.right[k + 1 + offset] -= factor * self.right[k];
                }
            }
        }
        for k in (0..n).rev() {
            let row = &self.cells[k * n + k..(k + 1) * n];
            let known: f64 = (row[1..].iter().zip(&self.right[k + 1..]))
                .map(|(cell, value)| cell * value)
                .sum();
            self.right[k] = (self.right[k] - known) / row[0];
        }
        Ok(&self.right)
    }
}

fn refill(list: &mut Vec<f64>, size: usize) {
    list.clear();
    list.resize(size, 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Random equations with many zeros, some on the diagonal: however many unknowns are called
    /// curved, the answer fits the equations.
    #[test]
    fn reduced_equations_have_the_same_answer() {
        let mut state = 1u64;
        let mut random = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as f64 / (1u64 << 31) as f64
        };
        let mut solved = 0;
        for round in 0..3000 {
            let n = 1 + round % 9;
            let mut cells = vec![0.0; n * n];
            for cell in &mut cells {
                if random() < 0.5 {
                    *cell = (random() - 0.5) * 10f64.powf(6.0 * random() - 3.0);
                }
            }
            let right: Vec<f64> = (0..n).map(|_| random() - 0.5).collect();
            let mut whole = Dense {
                size: n,
                cells: cells.clone(),
                right: right.clone(),
                largest: vec![0.0; n],
            };
            let Ok(expected) = whole.solve().map(<[f64]>::to_vec) else {
                continue;
            };
            // Leave out equations that are nearly singular: their answer is mostly rounding.
            if expected.iter().any(|value| value.abs() > 1e6) {
                continue;
            }
            solved += 1;
            let curved: Vec<usize> = (0..n).filter(|_| random() < 0.4).collect();
            let mut equations = Equations::default();
            equations.clear(n);
            for (cell, value) in cells.iter().enumerate() {
                equations.add(cell / n, cell % n, *value);
            }
            equations.reduce(&curved);
            // The factors serve any right side.
            for scale in [1.0, -3.0] {
                equations.clear_right();
                for (row, value) in right.iter().enumerate() {
                    equations.add_right(row, scale * value);
                }
                equations.reduce_right();
                equations.start_rest();
                assert!(equations.rest.size >= curved.len());
                equations.rest.solve().unwrap();
                for (value, expected) in equations.finish().iter().zip(&expected) {
                    let expected = scale * expected;
                    assert!(
                        (value - expected).abs() <= 1e-6 * (1.0 + expected.abs()),
                        "{value} {expected}"
                    );
                }
            }
        }
        assert!(solved > 1500, "{solved}");
    }

    /// A long chain of resistors with a few cross links, large enough to be treated as sparse:
    /// the answer fits the equations, also when the values change and the order is used again.
    #[test]
    fn large_equations_have_the_same_answer() {
        let n = 3 * LARGE;
        let curved: Vec<usize> = (5..n).step_by(5).collect();
        let mut equations = Equations::default();
        for round in 0..6 {
            // Round 3 takes away what was the largest value of some rows: other pivots.
            let strong = if round < 3 { 1e3 } else { 1e-3 };
            let mut cells = vec![0.0; n * n];
            equations.clear(n);
            let mut add = |row: usize, column: usize, value: f64, equations: &mut Equations| {
                cells[row * n + column] += value;
                equations.add(row, column, value);
            };
            for at in 0..n {
                add(at, at, 2.0 + (at + round) as f64 % 7.0 * strong, &mut equations);
                let next = (at + 1) % n;
                for other in [next, (at * 37 + 11) % n] {
                    add(at, at, 1.0, &mut equations);
                    add(other, other, 1.0, &mut equations);
                    add(at, other, -1.0, &mut equations);
                    add(other, at, -1.0, &mut equations);
                }
            }
            // Many of them are met again as neighbours of the columns taken out.
            equations.reduce(&curved);
            // Kept factors serve again after others were made.
            let key = |round: usize| (round as u64, 0, 0);
            equations.keep(key(round), &[round as u64]);
            // Under the same key but for other values: another matrix.
            assert!(!equations.recall(&key(round), &[99]));
            if round > 0 {
                assert!(equations.recall(&key(round - 1), &[round as u64 - 1]));
                assert!(equations.recall(&key(round), &[round as u64]));
            }
            for row in 0..n {
                equations.add_right(row, row as f64 % 5.0 - 2.0);
            }
            equations.reduce_right();
            equations.start_rest();
            equations.rest.solve().unwrap();
            let answer = equations.finish();
            for row in 0..n {
                let left: f64 = (0..n).map(|column| cells[row * n + column] * answer[column]).sum();
                assert!((left - (row as f64 % 5.0 - 2.0)).abs() < 1e-6, "{round} {row}: {left}");
            }
        }
    }

    #[test]
    fn an_open_unknown_is_named() {
        // Two unknowns joined to each other only, and one that is fixed.
        let mut equations = Equations::default();
        equations.clear(3);
        for (row, column, value) in [(0, 0, 0.1), (0, 1, -0.1), (1, 0, -0.1), (1, 1, 0.1), (2, 2, 1.0)] {
            equations.add(row, column, value);
        }
        equations.reduce(&[]);
        equations.start_rest();
        let place = equations.rest.solve().unwrap_err();
        assert!(equations.unknown(place) < 2);
    }
}
