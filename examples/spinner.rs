// Shows possible styles for the animated A. Run: cargo run --example spinner
use std::io::Write;
use std::time::Duration;

fn main() {
    let ramp = [51, 45, 39, 33, 63, 99, 135, 171, 207, 171, 135, 99, 63, 33, 39, 45];
    let badge = |c: u8| format!("\x1b[1;30;48;5;{c}m A \x1b[0m");
    let letters = ["A", "Λ", "Δ", "∀", "Å", "Ā", "Ǎ", "Ä"];
    let small = ["ᴀ", "a", "A", "a"];
    for n in 0..160usize {
        let c = ramp[n % ramp.len()];
        let gray = 236 + (if n % 32 < 16 { n % 16 } else { 15 - n % 16 }) as u8;
        let wave: String = (0..10).map(|i| format!("\x1b[38;5;{}m━", ramp[(n + 16 - i) % 16])).collect();
        let rows = [
            format!("1  color rotation     {} thinking", badge(c)),
            format!("2  breathing          \x1b[1;38;5;51;48;5;{gray}m A \x1b[0m thinking"),
            format!("3  changing letters   \x1b[1;30;46m {} \x1b[0m thinking", letters[n / 2 % letters.len()]),
            format!("4  growing letter     \x1b[1;36m {} \x1b[0m thinking", small[n / 3 % small.len()]),
            format!("5  A with a wave      {}{wave}\x1b[0m thinking", badge(51)),
        ];
        print!("\x1b[?25l{}", rows.map(|r| format!("\x1b[K{r}\r\n")).concat());
        print!("\x1b[5A");
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_millis(90));
    }
    print!("\x1b[5B\x1b[?25h");
}
