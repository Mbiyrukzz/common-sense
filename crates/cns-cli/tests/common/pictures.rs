//! What the game in `examples/blocks` draws, in a window by SDL or in a page.

use std::collections::BTreeSet;
use std::path::Path;

/// Looks at the four pictures that `examples/blocks` has drawn into this folder. `out` is what it has printed, which says what has to
/// be on them.
pub fn check(out: &str, folder: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blocks/src/draw.cns");
    let colors = std::fs::read_to_string(source).unwrap();
    let colors: Vec<[u8; 3]> = colors
        .lines()
        .filter(|line| line.contains("sdl.Color { red"))
        .map(|line| {
            let parts = line.split(|c: char| !c.is_ascii_digit());
            let parts: Vec<u8> = parts.filter_map(|part| part.parse().ok()).collect();
            parts.try_into().unwrap()
        })
        .collect();
    let [back, empty, shade, _, _, shapes @ ..] = &colors[..] else {
        panic!("{colors:?}");
    };
    let mut seen = BTreeSet::new();
    let pictures: Vec<&str> = out.split_inclusive(" points\n").collect();
    assert_eq!(pictures.len(), 5, "{out}");
    for (number, rows) in (1..).zip(&pictures[1..]) {
        let picture = std::fs::read(folder.join(format!("{number}.bmp"))).unwrap();
        let color = |x: usize, y: usize| pixel(&picture, x, y);
        assert_eq!(color(5, 5), *back);
        for (y, row) in rows.lines().take(20).enumerate() {
            for (x, cell) in row.chars().enumerate() {
                let wanted = match cell {
                    '.' => empty,
                    '+' => shade,
                    shape => &shapes[shape.to_digit(10).unwrap() as usize - 1],
                };
                let (left, top) = (20 + 28 * x, 20 + 28 * y);
                for (x, y) in [(left, top), (left + 13, top + 13), (left + 26, top + 26)] {
                    assert_eq!(color(x, y), *wanted, "{number}.bmp at {x}, {y}, {cell}");
                }
                assert_eq!(color(left + 27, top + 27), *back);
                seen.insert(cell);
            }
        }
    }
    assert_eq!(seen.into_iter().collect::<String>(), "+.1234567");
}

/// The colour in a file as Windows has them, with 24 bits for each and the lowest row first.
fn pixel(picture: &[u8], x: usize, y: usize) -> [u8; 3] {
    let number = |at: usize| u32::from_le_bytes(picture[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!((&picture[..2], picture[28]), (&b"BM"[..], 24));
    let (start, width, height) = (number(10), number(18), number(22));
    let row = (width * 3).next_multiple_of(4);
    let at = start + (height - 1 - y) * row + 3 * x;
    [picture[at + 2], picture[at + 1], picture[at]]
}
