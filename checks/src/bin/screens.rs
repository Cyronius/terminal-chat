// Turns a session from site/record.py into the screens of the GIF, 2026-12-28. Use: screens < session.json > screens.json
use serde_json::{json, Value};

fn color(c: vt100::Color) -> Value {
    match c {
        vt100::Color::Default => Value::Null,
        vt100::Color::Idx(i) => json!(i),
        vt100::Color::Rgb(r, g, b) => json!([r, g, b]),
    }
}

fn main() {
    let d: Value = serde_json::from_reader(std::io::stdin()).unwrap();
    let (rows, cols) = (d["rows"].as_u64().unwrap() as u16, d["cols"].as_u64().unwrap() as u16);
    let mut p = vt100::Parser::new(rows, cols, 0);
    let mut out = Vec::new();
    for e in d["log"].as_array().unwrap() {
        // The recorder stores each byte as one character.
        p.process(&e[1].as_str().unwrap().chars().map(|c| c as u8).collect::<Vec<_>>());
        let s = p.screen();
        let mut runs = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let Some(x) = s.cell(r, c) else { continue };
                if x.has_contents() || x.bgcolor() != vt100::Color::Default {
                    let text = if x.has_contents() { x.contents() } else { " " };
                    runs.push(json!([r, c, text, color(x.fgcolor()), color(x.bgcolor()), x.bold(), x.dim()]));
                }
            }
        }
        let (r, c) = s.cursor_position();
        out.push(json!({"t": e[0], "cells": runs, "cursor": if s.hide_cursor() { Value::Null } else { json!([r, c]) }}));
    }
    println!("{}", json!({"rows": rows, "cols": cols, "marks": d["marks"], "screens": out}));
}
