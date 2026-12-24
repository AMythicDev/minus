use super::*;

fn png() -> Vec<u8> {
    let mut v = PNG_MAGIC.to_vec();
    v.extend_from_slice(&[0, 0, 0, 13]);
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&[0; 17]);
    v
}

#[test]
fn rejects_bad_input() {
    assert!(Image::new(b"nope", 2, 2).is_err());
    assert!(Image::new(&png(), 0, 2).is_err());
    assert!(Image::new(&png(), 2, MAX_CELLS + 1).is_err());
    assert!(Image::new(&png(), 2, 2).is_ok());
}

#[test]
fn placeholder_shape() {
    let p = placeholder(0x0001_0203, 3, 2);
    let lines: Vec<_> = p.lines().collect();
    assert_eq!(lines.len(), 2);
    for l in &lines {
        assert!(l.starts_with("\x1b[38;2;1;2;3m") && l.ends_with("\x1b[39m"));
        assert_eq!(l.matches(PLACEHOLDER).count(), 3);
    }
    // 2nd row, 3rd column carry diacritic 1 and 2
    let cells: Vec<char> = lines[1]
        .chars()
        .filter(|c| !c.is_ascii() || *c == PLACEHOLDER)
        .collect();
    assert_eq!(cells[7] as u32, DIACRITICS[1]);
    assert_eq!(cells[8] as u32, DIACRITICS[2]);
}

#[test]
fn transmit_is_chunked() {
    let data = vec![7u8; 10_000];
    let s = transmit_seq(5, &data, 4, 4);
    let seqs: Vec<_> = s.split("\x1b\\").filter(|x| !x.is_empty()).collect();
    // 10000 bytes -> 13336 base64 chars -> 4 chunks of at most 4096
    assert_eq!(seqs.len(), 4);
    assert!(seqs[0].starts_with("\x1b_Ga=T,U=1,f=100,i=5,c=4,r=4,q=2,m=1;"));
    assert!(seqs[1].starts_with("\x1b_Gm=1;"));
    assert!(seqs[3].starts_with("\x1b_Gm=0;"));
    let joined: String = seqs.iter().map(|x| x.split_once(';').unwrap().1).collect();
    assert_eq!(STANDARD.decode(joined).unwrap(), data);
}

#[test]
fn ids_are_24_bit_and_distinct() {
    let (a, b) = (next_id(), next_id());
    assert!(a != b && a != 0 && a <= 0x00FF_FFFF);
    assert_eq!(delete_seq(9), "\x1b_Ga=d,d=I,i=9,q=2\x1b\\");
}

#[test]
fn max_cells_matches_table() {
    assert_eq!(usize::from(MAX_CELLS), DIACRITICS.len());
}
