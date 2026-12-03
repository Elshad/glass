//! Numbered boxes drawn on a screenshot over the elements a snapshot found, so an agent
//! sees which number is which: box N is the snapshot's `eN`.

use crate::lossless::RawFrame;

/// Digits, 3×5, a row per byte (low 3 bits, left to right).
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const SCALE: usize = 2;
/// BGRA.
const BOX: [u8; 4] = [255, 0, 230, 255];
const INK: [u8; 4] = [255, 255, 255, 255];

/// Draws box `n` around `rect` (x, y, width, height in the frame's pixels).
pub fn draw(frame: &mut RawFrame, n: usize, rect: [f64; 4]) {
    let (fw, fh) = (frame.width as i64, frame.height as i64);
    let [x, y, w, h] = rect.map(|v| v.round() as i64);
    let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + w).min(fw - 1), (y + h).min(fh - 1));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for t in 0..2 {
        hline(frame, x0, x1, y0 + t);
        hline(frame, x0, x1, y1 - t);
        vline(frame, x0 + t, y0, y1);
        vline(frame, x1 - t, y0, y1);
    }
    // The number on a tab at the top left, inside the box when it's at the top edge.
    let digits: Vec<usize> = n.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let (tw, th) = ((digits.len() * 4 + 1) * SCALE, 7 * SCALE);
    let (tx, ty) = (x0, if y0 >= th as i64 { y0 - th as i64 } else { y0 });
    for yy in ty..(ty + th as i64).min(fh) {
        hline(frame, tx, (tx + tw as i64 - 1).min(fw - 1), yy);
    }
    for (i, d) in digits.iter().enumerate() {
        for (row, bits) in DIGITS[*d].iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) != 0 {
                    let px = tx + ((1 + i * 4 + col) * SCALE) as i64;
                    let py = ty + ((1 + row) * SCALE) as i64;
                    for dy in 0..SCALE as i64 {
                        for dx in 0..SCALE as i64 {
                            put(frame, px + dx, py + dy, INK);
                        }
                    }
                }
            }
        }
    }
}

fn put(frame: &mut RawFrame, x: i64, y: i64, c: [u8; 4]) {
    if x < 0 || y < 0 || x >= frame.width as i64 || y >= frame.height as i64 {
        return;
    }
    let i = (y as usize * frame.width + x as usize) * 4;
    frame.bgra[i..i + 4].copy_from_slice(&c);
}

fn hline(frame: &mut RawFrame, x0: i64, x1: i64, y: i64) {
    for x in x0..=x1 {
        put(frame, x, y, BOX);
    }
}

fn vline(frame: &mut RawFrame, x: i64, y0: i64, y1: i64) {
    for y in y0..=y1 {
        put(frame, x, y, BOX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_and_its_number_land_inside_the_picture() {
        let mut f = RawFrame { width: 40, height: 30, bgra: vec![0; 40 * 30 * 4], capture_us: 0 };
        draw(&mut f, 12, [5.0, 2.0, 30.0, 20.0]);
        let at = |x: usize, y: usize| f.bgra[(y * 40 + x) * 4..][..4].to_vec();
        assert_eq!(at(5, 10), BOX.to_vec(), "left edge");
        assert_eq!(at(34, 10), BOX.to_vec(), "right edge");
        assert_eq!(at(28, 18), vec![0; 4], "inside stays clear");
        // At the top edge, the tab goes inside: "1"'s top-middle pixel is ink.
        assert_eq!(at(5 + 2 * SCALE, 2 + SCALE), INK.to_vec());
        // Off the picture: nothing drawn, nothing panics.
        draw(&mut f, 3, [100.0, 100.0, 10.0, 10.0]);
    }
}
