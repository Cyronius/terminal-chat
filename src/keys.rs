#[derive(Debug, PartialEq, Clone)]
pub enum Key {
    Char(char),
    Alt(char),
    Ctrl(char),
    Enter,
    Backspace,
    Esc,
    Tab,
    // The left button at a column and row, from 0. None is any other mouse event.
    Mouse(Option<(u16, u16)>),
    // A terminal's answer to a query, which the inner program waits for.
    Reply,
    // Key releases and lone modifier keys.
    Ignore,
    Other,
}

#[derive(Default)]
pub struct Decoder {
    rest: Vec<u8>,
    high: Option<u16>,
    // Windows can send a sequence, such as a mouse report, as one key event for each character.
    inner: Vec<u8>,
    inner_raw: Vec<u8>,
}

// The character of an event that has no real key.
fn wrapped(event: &[u8]) -> Option<u8> {
    let args = std::str::from_utf8(event.strip_prefix(b"\x1b[")?.strip_suffix(b"_")?).ok()?;
    let n: Vec<u32> = args.split(';').map(|p| p.parse().unwrap_or(0)).collect();
    match n[..] {
        [0, 0, c, 1, ..] if c < 0x80 && c != 0 => Some(c as u8),
        _ => None,
    }
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<(Key, Vec<u8>)> {
        self.rest.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.rest);
        let mut keys = Vec::new();
        let mut i = 0;
        while i < buf.len() {
            match self.one(&buf[i..]) {
                Some((key, n)) => {
                    let raw = &buf[i..i + n];
                    i += n;
                    match wrapped(raw) {
                        Some(c) if c == 0x1b || !self.inner.is_empty() => {
                            self.inner.push(c);
                            self.inner_raw.extend_from_slice(raw);
                            let inner = self.inner.clone();
                            if let Some((key, _)) = self.one(&inner) {
                                self.inner.clear();
                                keys.push((key, std::mem::take(&mut self.inner_raw)));
                            }
                        }
                        _ => keys.push((key, raw.to_vec())),
                    }
                }
                None => {
                    self.rest = buf[i..].to_vec();
                    break;
                }
            }
        }
        keys
    }

    // Alt+A is Esc then "a", and the two can arrive in separate reads.
    pub fn lone_esc(&self) -> bool {
        self.rest == [0x1b] || self.inner == [0x1b]
    }

    pub fn take_esc(&mut self) -> Vec<(Key, Vec<u8>)> {
        if self.inner == [0x1b] {
            self.inner.clear();
            return vec![(Key::Esc, std::mem::take(&mut self.inner_raw))];
        }
        self.rest.clear();
        vec![(Key::Esc, vec![0x1b])]
    }

    fn one(&mut self, b: &[u8]) -> Option<(Key, usize)> {
        match b[0] {
            0x1b if b.len() == 1 => None,
            0x1b if b[1] == b'[' => {
                let end = b[2..].iter().position(|c| (0x40..=0x7e).contains(c))? + 2;
                let args = std::str::from_utf8(&b[2..end]).unwrap_or("");
                let key = match b[end] {
                    b'M' | b'm' if args.starts_with('<') => Key::Mouse(click(&args[1..], b[end])),
                    b'_' => self.win32(args),
                    b'R' | b'c' | b'n' | b'y' | b't' => Key::Reply,
                    b'I' | b'O' => Key::Ignore,
                    _ => Key::Other,
                };
                Some((key, end + 1))
            }
            0x1b if b[1] == b'O' => (b.len() > 2).then_some((Key::Other, 3)),
            0x1b if b[1] == 0x1b => Some((Key::Esc, 1)),
            0x1b => Some((Key::Alt(b[1].to_ascii_lowercase() as char), 2)),
            b'\r' | b'\n' => Some((Key::Enter, 1)),
            0x7f | 0x08 => Some((Key::Backspace, 1)),
            b'\t' => Some((Key::Tab, 1)),
            0 => Some((Key::Other, 1)),
            c @ 1..=26 => Some((Key::Ctrl((c + 96) as char), 1)),
            c if c < 0x20 => Some((Key::Other, 1)),
            c => {
                let n = if c < 0x80 { 1 } else if c < 0xe0 { 2 } else if c < 0xf0 { 3 } else { 4 };
                if b.len() < n {
                    return None;
                }
                let key = std::str::from_utf8(&b[..n]).ok().and_then(|s| s.chars().next());
                Some((key.map_or(Key::Other, Key::Char), n))
            }
        }
    }

    // Windows Terminal can send keys as ESC [ Vk ; Sc ; Uc ; Kd ; Cs ; Rc _
    fn win32(&mut self, args: &str) -> Key {
        let n: Vec<u32> = args.split(';').map(|p| p.parse().unwrap_or(0)).collect();
        let at = |i: usize| n.get(i).copied().unwrap_or(0);
        let (vk, uc, down, state) = (at(0), at(2), at(3), at(4));
        if down == 0 || matches!(vk, 16..=18 | 20 | 91 | 92 | 144 | 145) {
            return Key::Ignore;
        }
        let (alt, ctrl) = (state & 0x3 != 0, state & 0xc != 0);
        match vk {
            13 => return Key::Enter,
            8 => return Key::Backspace,
            27 => return Key::Esc,
            9 => return Key::Tab,
            65..=90 if ctrl && !alt => return Key::Ctrl((vk as u8 + 32) as char),
            65..=90 if alt && !ctrl => return Key::Alt((vk as u8 + 32) as char),
            _ => {}
        }
        let unit = uc as u16;
        if (0xd800..0xdc00).contains(&unit) {
            self.high = Some(unit);
            return Key::Ignore;
        }
        let units: Vec<u16> = self.high.take().into_iter().chain([unit]).collect();
        match String::from_utf16(&units).ok().and_then(|s| s.chars().next()) {
            Some(c) if c >= ' ' && c != '\x7f' => Key::Char(c),
            _ => Key::Other,
        }
    }
}

fn click(args: &str, end: u8) -> Option<(u16, u16)> {
    let n: Vec<u16> = args.split(';').filter_map(|p| p.parse().ok()).collect();
    match n[..] {
        [0, x, y] if end == b'M' => Some((x.checked_sub(1)?, y.checked_sub(1)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(b: &[u8]) -> Vec<Key> {
        Decoder::default().push(b).into_iter().map(|k| k.0).collect()
    }

    #[test]
    fn plain_and_win32_keys_match() {
        assert_eq!(keys(b"a \r"), [Key::Char('a'), Key::Char(' '), Key::Enter]);
        let win = b"\x1b[65;30;97;1;0;1_\x1b[65;30;97;0;0;1_\x1b[32;57;32;1;0;1_\x1b[13;28;13;1;0;1_";
        assert_eq!(keys(win), [Key::Char('a'), Key::Ignore, Key::Char(' '), Key::Enter]);
        assert_eq!(keys(b"\x1ba"), [Key::Alt('a')]);
        assert_eq!(keys(b"\x1b[<0;5;2M\x1b[<0;5;2m\x1b[<2;5;2M"), [Key::Mouse(Some((4, 1))), Key::Mouse(None), Key::Mouse(None)]);
        assert_eq!(keys(b"\x1b[65;30;97;1;2;1_"), [Key::Alt('a')]);
    }

    // Traces: ASK-SUGGEST
    #[test]
    fn a_sequence_in_single_key_events_is_one_key() {
        let wrap = |s: &str| s.bytes().map(|b| format!("\x1b[0;0;{b};1;0;1_")).collect::<String>();
        let mut d = Decoder::default();
        let click = wrap("\x1b[<0;5;2M");
        assert_eq!(d.push(format!("{click}{}", wrap("x")).as_bytes()), [(Key::Mouse(Some((4, 1))), click.into_bytes()), (Key::Char('x'), wrap("x").into_bytes())]);
        assert!(d.push(wrap("\x1b").as_bytes()).is_empty() && d.lone_esc());
        assert_eq!(d.take_esc(), [(Key::Esc, wrap("\x1b").into_bytes())]);
        assert_eq!(d.push(wrap("\x1b[12;1R").as_bytes())[0].0, Key::Reply);
    }

    #[test]
    fn split_sequences_wait_for_the_rest() {
        let mut d = Decoder::default();
        assert!(d.push(b"\x1b[65;30").is_empty());
        assert_eq!(d.push(b";97;1;0;1_")[0].0, Key::Char('a'));
        assert!(d.push(b"\x1b").is_empty() && d.lone_esc());
        assert_eq!(d.push(b"a")[0].0, Key::Alt('a'));
        assert!(d.push(&[0xc3]).is_empty());
        assert_eq!(d.push(&[0xa9])[0].0, Key::Char('é'));
    }
}
