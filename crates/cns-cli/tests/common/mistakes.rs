//! Reads the mistakes that `cns` shows.

/// A mistake as `cns` shows it.
// Not every test looks at all of it.
#[allow(dead_code)]
#[derive(Debug)]
pub struct Shown {
    pub code: String,
    pub line: usize,
    pub column: usize,
    /// How much of the line is marked.
    pub length: usize,
    pub text: String,
}

pub fn shown(err: &str) -> Vec<Shown> {
    let mut all = Vec::new();
    let starts: Vec<usize> = err.match_indices("[E").map(|(at, _)| at).collect();
    let starts = starts
        .into_iter()
        .filter(|&at| at == 0 || err[..at].ends_with('\n'));
    let starts: Vec<usize> = starts.collect();
    for (i, &start) in starts.iter().enumerate() {
        let text = &err[start..starts.get(i + 1).map_or(err.len(), |next| *next)];
        let place = text
            .split_once("─[ ")
            .unwrap()
            .1
            .split_once(" ]")
            .unwrap()
            .0;
        let mut numbers = place.rsplitn(3, ':').map(|number| number.parse::<usize>());
        let column = numbers.next().unwrap().unwrap();
        let line = numbers.next().unwrap().unwrap();
        let mut lines = text.lines();
        let number = line.to_string();
        lines
            .find(|line| {
                line.trim_start()
                    .split_once(" │")
                    .is_some_and(|(n, _)| n == number)
            })
            .unwrap_or_else(|| panic!("{text}"));
        let marks = lines.next().unwrap();
        all.push(Shown {
            code: text[1..6].to_string(),
            line,
            column,
            length: marks.chars().filter(|c| "─┬".contains(*c)).count(),
            text: text.to_string(),
        });
    }
    all
}
