pub mod display;
pub mod term;

/// Return the number of digits in `num`
pub const fn digits(num: usize) -> usize {
    (if num == 0 { 0 } else { num.ilog10() as usize }) + 1
}

/// Stores the location of first row each line
///
/// Due to line wrapping, each line may or may not occupy exactly one row on the terminal
/// Hence we nned to keep track where the first row o each line is positioned in the entire text
/// array.
#[derive(Debug)]
pub struct LinesRowMap(Vec<usize>);

impl LinesRowMap {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    pub fn insert(&mut self, ln: usize) {
        self.0.push(ln);
    }

    /// Forget every line from `line` on
    pub fn truncate(&mut self, line: usize) {
        self.0.truncate(line);
    }

    /// Number of lines mapped
    #[cfg(test)]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    pub fn get(&self, ln: usize) -> Option<&usize> {
        self.0.get(ln)
    }

    pub(crate) fn row_to_line(&self, row: usize) -> Option<usize> {
        if self.0.is_empty() {
            return None;
        }

        Some(match self.0.binary_search(&row) {
            Ok(idx) => idx,
            Err(0) => 0,
            Err(idx) => idx.saturating_sub(1),
        })
    }
}
