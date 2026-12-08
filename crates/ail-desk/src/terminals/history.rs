use std::collections::VecDeque;

const CHUNK_BYTES: usize = 64 * 1024;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINES: usize = 5_000;

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Ground,
    Utf8(u8),
    Escape,
    Csi,
    String(bool),
    StringEnd,
}

#[derive(Clone, Copy, Default)]
struct Sequence {
    query: bool,
    alt: Option<Option<u16>>,
}

struct Mark {
    start: usize,
    end: usize,
    sequence: Sequence,
}

#[derive(Default)]
struct Block {
    start: u64,
    offset: usize,
    data: Vec<u8>,
    marks: Vec<Mark>,
}

#[derive(Default)]
pub(super) struct History {
    blocks: VecDeque<Block>,
    end: u64,
    lines: usize,
    mode: Mode,
    pending: Vec<u8>,
    oversized: bool,
    finished: bool,
    alt: Option<u16>,
}

impl History {
    pub fn finish_output(&mut self) {
        self.pending.clear();
        self.mode = Mode::Ground;
        self.oversized = false;
        self.finished = true;
    }

    pub fn start(&self) -> u64 {
        self.blocks
            .front()
            .map_or(self.end, |block| block.start + block.offset as u64)
    }

    pub fn fence(&self) -> u64 {
        self.end + u64::from(!matches!(self.mode, Mode::Ground))
    }

    pub fn replay_end(&self, fence: u64) -> u64 {
        let fence = if self.finished {
            fence.min(self.end)
        } else {
            fence
        };
        if fence <= self.start() || fence > self.end {
            return fence;
        }
        let index = self
            .blocks
            .partition_point(|block| block.start + (block.data.len() as u64) < fence);
        let block = &self.blocks[index];
        let mut offset = (fence - block.start) as usize;
        let mark = block.marks.partition_point(|mark| mark.end <= offset);
        if let Some(mark) = block.marks.get(mark).filter(|mark| mark.start < offset) {
            offset = mark.end;
        }
        while block
            .data
            .get(offset)
            .is_some_and(|byte| (0x80..=0xbf).contains(byte))
        {
            offset += 1;
        }
        block.start + offset as u64
    }

    pub fn prefix(&self) -> Option<Vec<u8>> {
        self.alt.map(|alt| format!("\x1b[?{alt}h").into_bytes())
    }

    pub fn push(&mut self, mut bytes: &[u8]) {
        while let Some((&byte, rest)) = bytes.split_first() {
            match self.mode {
                Mode::Ground => {
                    let plain = bytes
                        .iter()
                        .position(|&b| b == 0x1b || b >= 0xc2)
                        .unwrap_or(bytes.len());
                    if plain != 0 {
                        self.append(&bytes[..plain], None);
                        bytes = &bytes[plain..];
                        continue;
                    }
                    self.mode = match byte {
                        0x1b => Mode::Escape,
                        0xc2..=0xdf => Mode::Utf8(1),
                        0xe0..=0xef => Mode::Utf8(2),
                        0xf0..=0xf4 => Mode::Utf8(3),
                        _ => Mode::Ground,
                    };
                }
                Mode::Utf8(_) if !(0x80..=0xbf).contains(&byte) => {
                    self.finish();
                    continue;
                }
                Mode::Utf8(1) => self.mode = Mode::Ground,
                Mode::Utf8(n) => self.mode = Mode::Utf8(n - 1),
                Mode::StringEnd if byte != b'\\' => {
                    self.pending.pop();
                    self.finish();
                    self.pending.push(0x1b);
                    self.mode = Mode::Escape;
                    continue;
                }
                Mode::StringEnd => self.mode = Mode::Ground,
                Mode::String(_) if byte == 0x1b => self.mode = Mode::StringEnd,
                Mode::String(osc) if matches!(byte, 0x18 | 0x1a) || osc && byte == 0x07 => {
                    self.mode = Mode::Ground;
                }
                Mode::String(_) => {}
                _ if byte == 0x1b => {
                    self.finish();
                    self.mode = Mode::Escape;
                }
                _ if matches!(byte, 0x18 | 0x1a) => self.mode = Mode::Ground,
                Mode::Escape if self.pending.len() == 1 => {
                    self.mode = match byte {
                        b'[' => Mode::Csi,
                        b']' => Mode::String(true),
                        b'P' | b'X' | b'^' | b'_' => Mode::String(false),
                        0..=0x2f => Mode::Escape,
                        _ => Mode::Ground,
                    };
                }
                Mode::Escape if (0x30..=0x7e).contains(&byte) => self.mode = Mode::Ground,
                Mode::Csi if (0x40..=0x7e).contains(&byte) => self.mode = Mode::Ground,
                Mode::Escape | Mode::Csi => {}
            }
            if !self.oversized {
                self.pending.push(byte);
                if self.pending.len() > MAX_BYTES {
                    self.pending = Vec::new();
                    self.oversized = true;
                }
            }
            if matches!(self.mode, Mode::Ground) {
                self.finish();
            }
            bytes = rest;
        }
        self.trim();
    }

    fn finish(&mut self) {
        self.mode = Mode::Ground;
        if std::mem::take(&mut self.oversized) {
            self.evict_to(self.end);
            self.end += 1;
            return;
        }
        let mut pending = std::mem::take(&mut self.pending);
        let sequence = pending.starts_with(b"\x1b").then(|| classify(&pending));
        self.append(&pending, sequence);
        pending.clear();
        if pending.capacity() <= CHUNK_BYTES {
            self.pending = pending;
        }
    }

    fn append(&mut self, data: &[u8], sequence: Option<Sequence>) {
        if data.is_empty() {
            return;
        }
        if self
            .blocks
            .back()
            .is_none_or(|block| block.data.len() + data.len() > CHUNK_BYTES)
        {
            self.blocks.push_back(Block {
                start: self.end,
                ..Block::default()
            });
        }
        let block = self.blocks.back_mut().expect("block exists");
        if let Some(sequence) = sequence {
            block.marks.push(Mark {
                start: block.data.len(),
                end: block.data.len() + data.len(),
                sequence,
            });
        }
        block.data.extend_from_slice(data);
        self.end += data.len() as u64;
        self.lines += newlines(data);
    }

    fn trim(&mut self) {
        let trailing = self
            .blocks
            .back()
            .is_some_and(|block| !block.data.ends_with(b"\n"));
        let mut excess = (self.lines + usize::from(trailing)).saturating_sub(MAX_LINES);
        let mut cut = self.end.saturating_sub(MAX_BYTES as u64);
        for block in &self.blocks {
            if excess == 0 {
                break;
            }
            for (offset, &b) in block.data.iter().enumerate().skip(block.offset) {
                if b == b'\n' {
                    excess -= 1;
                    if excess == 0 {
                        cut = cut.max(block.start + offset as u64 + 1);
                        break;
                    }
                }
            }
        }
        self.evict_to(cut);
    }

    fn evict_to(&mut self, cut: u64) {
        while let Some(block) = self.blocks.front_mut() {
            let mut offset = cut.saturating_sub(block.start).min(block.data.len() as u64) as usize;
            if offset <= block.offset {
                break;
            }
            let index = block.marks.partition_point(|mark| mark.end <= offset);
            if let Some(mark) = block.marks.get(index).filter(|mark| mark.start < offset) {
                offset = mark.end;
            }
            while block
                .data
                .get(offset)
                .is_some_and(|b| (0x80..=0xbf).contains(b))
            {
                offset += 1;
            }
            for mark in &block.marks[block.marks.partition_point(|mark| mark.end <= block.offset)..]
            {
                if mark.end > offset {
                    break;
                }
                if let Some(alt) = mark.sequence.alt {
                    self.alt = alt;
                }
            }
            self.lines -= newlines(&block.data[block.offset..offset]);
            block.offset = offset;
            if offset < block.data.len() {
                break;
            }
            self.blocks.pop_front();
        }
    }

    pub fn read(&self, cursor: u64, replay: Option<u64>) -> Option<(Vec<u8>, u64)> {
        let index = self
            .blocks
            .partition_point(|block| block.start + block.data.len() as u64 <= cursor);
        let block = self.blocks.get(index)?;
        let start = (cursor - block.start) as usize;
        let mut end = (start + CHUNK_BYTES).min(block.data.len());
        let first_mark = block.marks.partition_point(|mark| mark.end <= start);
        let mut output = Vec::new();
        if let Some(fence) = replay {
            let fence = fence.saturating_sub(block.start) as usize;
            end = end.min(fence);
            let mut pos = start;
            for mark in &block.marks[first_mark..] {
                if mark.start >= end {
                    break;
                }
                if mark.sequence.query {
                    if pos < mark.start {
                        output.extend_from_slice(&block.data[pos..mark.start]);
                    }
                    pos = mark.end.min(end);
                }
            }
            output.extend_from_slice(&block.data[pos..end]);
        } else {
            output.extend_from_slice(&block.data[start..end]);
        }
        Some((output, block.start + end as u64))
    }
}

fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

fn classify(bytes: &[u8]) -> Sequence {
    let mut sequence = Sequence::default();
    match bytes {
        b"\x1bZ" => sequence.query = true,
        b"\x1bc" => sequence.alt = Some(None),
        [0x1b, b'[', body @ .., last] => {
            let body: Vec<_> = body
                .iter()
                .copied()
                .filter(|b| (0x20..=0x3f).contains(b))
                .collect();
            let body = std::str::from_utf8(&body).expect("ASCII CSI parameters");
            sequence.query = match last {
                b'n' | b'R' | b'c' => true,
                b'p' | b'y' => body.ends_with('$'),
                b'q' => body.starts_with('>'),
                b'u' => body.starts_with('?'),
                b't' => matches!(body.split(';').next(), Some("14" | "16" | "18" | "19")),
                _ => false,
            };
            if let (Some(parameters), b'h' | b'l') = (body.strip_prefix('?'), last) {
                for mode in parameters.split(';').filter_map(|m| m.parse().ok()) {
                    if matches!(mode, 47 | 1047 | 1049) {
                        sequence.alt = Some((*last == b'h').then_some(mode));
                    }
                }
            }
        }
        [0x1b, b']', body @ ..] => {
            sequence.query = body
                .iter()
                .position(|&b| b == b';')
                .is_some_and(|separator| {
                    let kind = &body[..separator];
                    let value = &body[separator + 1..];
                    matches!(kind, b"10" | b"11" | b"12") && value.starts_with(b"?")
                        || kind == b"4" && value.contains(&b'?')
                });
        }
        [0x1b, b'P', body @ ..] => {
            sequence.query = [b"$q", b"+q"]
                .iter()
                .any(|prefix| body.starts_with(*prefix));
        }
        _ => {}
    }
    sequence
}
