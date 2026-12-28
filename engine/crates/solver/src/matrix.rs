//! Linear equations. Most of a circuit is linear and stays as it is while the search for the
//! working points goes on, so [`Equations`] takes all linear unknowns out once and leaves a small
//! [`Dense`] rest for the search. Boards are solved in small islands, where dense is fast enough.

/// A pivot this small against its column has lost all but about three digits
/// to rounding, as f64 carries 16. Better no answer than that one.
const SMALLEST_PIVOT: f64 = 1e-13;

/// Share of the largest cell in its column that a pivot of the linear part must have. Own choice:
/// it costs at most three digits. What fails here waits for the rest, where all rows can serve.
const GOOD_PIVOT: f64 = 1e-3;

#[derive(Clone, Default)]
pub(crate) struct Equations {
    size: usize,
    /// Row by row. After `reduce` it also holds the factors.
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
}

impl Equations {
    pub fn clear(&mut self, size: usize) {
        self.size = size;
        refill(&mut self.cells, size * size);
        self.clear_right();
    }

    pub fn clear_right(&mut self) {
        refill(&mut self.right, self.size);
    }

    pub fn add(&mut self, row: usize, column: usize, value: f64) {
        self.cells[row * self.size + column] += value;
    }

    pub fn add_right(&mut self, row: usize, value: f64) {
        self.right[row] += value;
    }

    /// Takes out all unknowns but the `curved` ones, by Gaussian elimination.
    pub fn reduce(&mut self, curved: &[usize]) {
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
        rest.cells.clone_from(&self.left);
        rest.largest.clone_from(&self.left_largest);
        rest.right.clear();
        rest.right
            .extend(self.rows[self.done..].iter().map(|&row| self.right[row]));
    }

    /// The unknown that has this place in `rest`.
    pub fn unknown(&self, place: usize) -> usize {
        self.columns[self.done + place]
    }

    /// All unknowns, once `rest` is solved.
    pub fn finish(&mut self) -> &[f64] {
        let n = self.size;
        self.solution.resize(n, 0.0);
        for (&column, value) in self.columns[self.done..].iter().zip(&self.rest.right) {
            self.solution[column] = *value;
        }
        for k in (0..self.done).rev() {
            let row = self.rows[k];
            let cells = &self.cells[row * n..(row + 1) * n];
            let known: f64 = self.columns[k + 1..]
                .iter()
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
            let pivot_row = &above[k * n..];
            for (offset, row) in below.chunks_exact_mut(n).enumerate() {
                let factor = row[k] / pivot_row[k];
                if factor != 0.0 {
                    for column in k + 1..n {
                        row[column] -= factor * pivot_row[column];
                    }
                    self.right[k + 1 + offset] -= factor * self.right[k];
                }
            }
        }
        for k in (0..n).rev() {
            let known: f64 = (k + 1..n)
                .map(|column| self.cells[k * n + column] * self.right[column])
                .sum();
            self.right[k] = (self.right[k] - known) / self.cells[k * n + k];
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
