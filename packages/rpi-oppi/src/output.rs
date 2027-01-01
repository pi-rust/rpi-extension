//! Bounded UTF-8 previews. A single progress line may itself be arbitrarily long.
use rpi_tools::output_decode::StreamDecoder;
use std::{
    collections::VecDeque,
    io::{self, Read},
};

struct Window {
    head: String,
    tail: VecDeque<char>,
    chars: usize,
    limit: usize,
}

impl Window {
    fn new(limit: usize) -> Self {
        Self {
            head: String::new(),
            tail: VecDeque::new(),
            chars: 0,
            limit,
        }
    }
    fn push(&mut self, c: char) {
        if self.chars < self.limit / 3 {
            self.head.push(c);
        } else {
            if self.tail.len() == self.limit - self.limit / 3 {
                self.tail.pop_front();
            }
            self.tail.push_back(c);
        }
        self.chars += 1;
    }
    fn clear(&mut self) {
        self.chars = 0;
        self.head.clear();
        self.tail.clear();
    }
    fn append(&mut self, frame: &mut Self) {
        for c in frame.head.chars() {
            self.push(c);
        }
        self.chars += frame.chars.saturating_sub(frame.limit);
        for c in frame.tail.drain(..) {
            self.push(c);
        }
        frame.clear();
    }
}

pub(super) struct Preview {
    head: String,
    tail: String,
    omitted: usize,
    lines: usize,
}

impl Preview {
    pub fn truncated(&self) -> bool {
        self.omitted != 0
    }

    pub fn render(self, path: Option<&str>) -> String {
        let Self {
            mut head,
            mut tail,
            mut omitted,
            lines,
        } = self;
        if omitted == 0 {
            head.push_str(&tail);
            return head;
        }
        if let Some((left, partial)) = head.rsplit_once('\n') {
            if partial.len() <= head.len() / 2 {
                omitted += partial.chars().count();
                head.truncate(left.len() + 1);
            }
        }
        let mut at_line_start = false;
        if let Some((partial, _)) = tail.split_once('\n') {
            if partial.len() < tail.len() / 2 {
                omitted += partial.chars().count() + 1;
                tail.drain(..partial.len() + 1);
                at_line_start = true;
            }
        }
        let first = head.matches('\n').count() + 1;
        let last = (lines.saturating_sub(
            usize::from(at_line_start)
                + tail
                    .strip_suffix('\n')
                    .unwrap_or(&tail)
                    .matches('\n')
                    .count(),
        ))
        .max(first);
        let log = match path {
            Some(path) => format!("Full output: {path}. Search with grep -n or read a range with sed -n 'START,ENDp'."),
            None => "Full log unavailable.".into(),
        };
        if !head.ends_with('\n') {
            head.push('\n');
        }
        format!("{head}[... {omitted} chars omitted (lines {first}-{last} of {lines}). {log} ...]\n{tail}")
    }
}

pub(super) fn capture(mut reader: impl Read, limit: usize) -> io::Result<Preview> {
    let mut decoder = StreamDecoder::new();
    let mut buf = [0; 16384];
    let mut all = Window::new(limit);
    let mut frame = Window::new(limit);
    let mut reset = false;
    let mut lines = 0;
    loop {
        let n = reader.read(&mut buf)?;
        let decoded = if n == 0 {
            decoder.finish()
        } else {
            decoder.push(&buf[..n])
        };
        for c in decoded.chars() {
            match c {
                '\r' => reset = true,
                '\n' => {
                    all.append(&mut frame);
                    all.push(c);
                    lines += 1;
                    reset = false;
                }
                c if c == '\t' || !c.is_control() => {
                    if reset {
                        frame.clear();
                        reset = false;
                    }
                    frame.push(c);
                }
                _ => (),
            }
        }
        if n == 0 {
            break;
        }
    }
    if frame.chars > 0 {
        lines += 1;
        all.append(&mut frame);
    }
    Ok(Preview {
        head: all.head,
        tail: all.tail.into_iter().collect(),
        omitted: all.chars.saturating_sub(limit),
        lines,
    })
}
