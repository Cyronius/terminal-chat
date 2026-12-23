#[derive(Debug, PartialEq)]
pub enum Mark {
    PromptEnd,
    OutputStart(String),
    CommandDone(i32),
}

#[derive(Debug, PartialEq)]
pub enum Piece {
    Text(Vec<u8>),
    Mark(Mark),
}

const START: &[u8] = b"\x1b]133;";

#[derive(Default)]
pub struct Splitter {
    rest: Vec<u8>,
}

impl Splitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Piece> {
        self.rest.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.rest);
        let mut pieces = Vec::new();
        let (mut from, mut i) = (0, 0);
        while i < buf.len() {
            if buf[i] != 0x1b {
                i += 1;
                continue;
            }
            let tail = &buf[i..];
            if !tail.starts_with(START) {
                if START.starts_with(tail) {
                    break;
                }
                i += 1;
                continue;
            }
            let Some((body, len)) = body(&tail[START.len()..]) else { break };
            if from < i {
                pieces.push(Piece::Text(buf[from..i].to_vec()));
            }
            pieces.extend(parse(body).map(Piece::Mark));
            i += START.len() + len;
            from = i;
        }
        if from < i {
            pieces.push(Piece::Text(buf[from..i].to_vec()));
        }
        self.rest = buf[i..].to_vec();
        pieces
    }
}

fn body(b: &[u8]) -> Option<(&[u8], usize)> {
    for i in 0..b.len() {
        if b[i] == 0x07 {
            return Some((&b[..i], i + 1));
        }
        if b[i] == 0x1b && b.get(i + 1) == Some(&b'\\') {
            return Some((&b[..i], i + 2));
        }
    }
    None
}

fn parse(body: &[u8]) -> Option<Mark> {
    let s = String::from_utf8_lossy(body);
    let (kind, arg) = s.split_once(';').unwrap_or((&s, ""));
    match kind {
        "B" => Some(Mark::PromptEnd),
        "C" => Some(Mark::OutputStart(decode(arg))),
        "D" => Some(Mark::CommandDone(arg.parse().unwrap_or(-1))),
        _ => None,
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_split_across_reads() {
        let all = b"x\x1b[1my\x1b]133;D;3\x07$ \x1b]133;B\x1b\\z\x1b]133;C;ls%20-l\x07";
        for cut in 0..all.len() {
            let mut s = Splitter::default();
            let mut p = s.push(&all[..cut]);
            p.extend(s.push(&all[cut..]));
            let text: Vec<u8> = p.iter().flat_map(|x| if let Piece::Text(t) = x { t.clone() } else { vec![] }).collect();
            assert_eq!(text, b"x\x1b[1my$ z", "cut at {cut}");
            let marks: Vec<_> = p.into_iter().filter(|x| matches!(x, Piece::Mark(_))).collect();
            assert_eq!(marks, [
                Piece::Mark(Mark::CommandDone(3)),
                Piece::Mark(Mark::PromptEnd),
                Piece::Mark(Mark::OutputStart("ls -l".into())),
            ]);
        }
    }
}
