//! gzip (RFC 1952) over deflate (RFC 1951), for a trace or stream file whose
//! name ends in `.gz` (TRACE.md, decision 0030 step 2). The engine takes no
//! dependencies, so this is its own: a writer (LZ77 with a short hash chain,
//! fixed Huffman codes) and a reader of any deflate stream. The writer's
//! output is plain gzip: `gzip -dc` and Node's `zlib` read it.
//!
//! A live stream calls `write` with `sync` for each event, which ends the
//! block and pads to a byte with an empty stored block, so every event written
//! so far can be decoded by a reader that stops there. Cut anywhere else, the
//! file is a truncated gzip member: a reader decodes what is whole and then
//! reports the missing end.

const WINDOW: usize = 32768;
const HASH_BITS: u32 = 15;
const CHAIN: usize = 128;
const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385,
    24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
];

/// The most the engine inflates of a file a client names (`read_trace`, a
/// `trace://` resource): a few kilobytes of gzip can hold gigabytes (a bomb).
/// A 200-a-side battle's stream reaches this in about 4 to 11 minutes, so it is
/// a guard for what a client points at, and never applies to the engine reading
/// back the file it has just written (`run`'s self-check passes no limit). A
/// file past it is refused with the limit named, never decoded to the end.
pub const MAX_INFLATED: usize = 1 << 30;

pub const MAGIC: [u8; 2] = [0x1f, 0x8b];

pub fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&MAGIC)
}

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (i, e) in t.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
        }
        *e = c;
    }
    t
}

/// The writer: one gzip member, built up call by call.
pub struct Gz {
    acc: u64,
    nacc: u32,
    out: Vec<u8>,
    /// The last of the input, so a match can reach back into earlier calls.
    buf: Vec<u8>,
    /// The position in all the input of `buf[0]`.
    base: usize,
    /// Positions below this are in the hash chains.
    ins: usize,
    head: Vec<usize>,
    prev: Vec<usize>,
    crc: u32,
    table: [u32; 256],
    len: u32,
}

impl Default for Gz {
    fn default() -> Gz {
        Gz::new()
    }
}

impl Gz {
    pub fn new() -> Gz {
        Gz {
            acc: 0,
            nacc: 0,
            // The header: deflate, no flags, no time, "unknown OS".
            out: vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255],
            buf: Vec::new(),
            base: 0,
            ins: 0,
            head: vec![0; 1 << HASH_BITS],
            prev: vec![0; WINDOW],
            crc: 0xffff_ffff,
            table: crc_table(),
            len: 0,
        }
    }

    fn bits(&mut self, v: u32, n: u32) {
        self.acc |= (v as u64) << self.nacc;
        self.nacc += n;
        while self.nacc >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.nacc -= 8;
        }
    }

    /// A Huffman code goes out most significant bit first.
    fn code(&mut self, code: u32, n: u32) {
        self.bits(code.reverse_bits() >> (32 - n), n);
    }

    fn literal(&mut self, v: u32) {
        match v {
            0..=143 => self.code(0x30 + v, 8),
            144..=255 => self.code(0x190 + v - 144, 9),
            256..=279 => self.code(v - 256, 7),
            _ => self.code(0xc0 + v - 280, 8),
        }
    }

    fn matched(&mut self, len: usize, dist: usize) {
        let l = LEN_BASE.partition_point(|b| *b as usize <= len) - 1;
        self.literal(257 + l as u32);
        self.bits((len - LEN_BASE[l] as usize) as u32, LEN_EXTRA[l] as u32);
        let d = DIST_BASE.partition_point(|b| *b as usize <= dist) - 1;
        self.code(d as u32, 5);
        self.bits((dist - DIST_BASE[d] as usize) as u32, DIST_EXTRA[d] as u32);
    }

    fn hash(&self, at: usize) -> usize {
        let b = &self.buf[at - self.base..];
        let v = b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16;
        (v.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS)) as usize
    }

    fn insert(&mut self, at: usize) {
        let h = self.hash(at);
        self.prev[at % WINDOW] = self.head[h];
        self.head[h] = at + 1;
    }

    /// The longest earlier match for the input at `at`: (length, distance).
    fn find(&self, at: usize, end: usize) -> Option<(usize, usize)> {
        let max = (end - at).min(258);
        let mut best = None;
        let mut cand = self.head[self.hash(at)];
        let mut last = at;
        for _ in 0..CHAIN {
            if cand == 0 {
                break;
            }
            let pos = cand - 1;
            if pos >= last || pos < self.base || at - pos > WINDOW {
                break;
            }
            let (a, b) = (pos - self.base, at - self.base);
            let n = (0..max).take_while(|i| self.buf[a + i] == self.buf[b + i]).count();
            if n >= 3 && best.is_none_or(|(m, _)| n > m) {
                best = Some((n, at - pos));
            }
            last = pos;
            cand = self.prev[pos % WINDOW];
        }
        best
    }

    /// Compress `data` into a block of its own; the bytes that are whole now.
    /// With `sync` the block is followed by an empty stored one, which pads
    /// to a byte and lets a reader decode everything written so far.
    pub fn write(&mut self, data: &[u8], sync: bool) -> Vec<u8> {
        for b in data {
            self.crc = self.table[((self.crc ^ *b as u32) & 0xff) as usize] ^ (self.crc >> 8);
        }
        self.len = self.len.wrapping_add(data.len() as u32);
        if self.buf.len() > 3 * WINDOW {
            let cut = self.buf.len() - WINDOW;
            self.buf.drain(..cut);
            self.base += cut;
        }
        let start = self.base + self.buf.len();
        self.buf.extend_from_slice(data);
        let end = self.base + self.buf.len();
        self.bits(0b010, 3); // not the last block, fixed codes
        let mut at = start;
        while at < end {
            while self.ins < at && self.ins + 3 <= end {
                self.insert(self.ins);
                self.ins += 1;
            }
            let found = if at + 3 <= end { self.find(at, end) } else { None };
            match found {
                Some((len, dist)) => {
                    self.matched(len, dist);
                    at += len;
                }
                None => {
                    self.literal(self.buf[at - self.base] as u32);
                    at += 1;
                }
            }
        }
        self.literal(256);
        if sync {
            self.bits(0, 3); // a stored block, empty: pad, then LEN and NLEN
            self.bits(0, (8 - self.nacc) % 8);
            self.out.extend_from_slice(&[0, 0, 0xff, 0xff]);
        }
        std::mem::take(&mut self.out)
    }

    /// The last block and the trailer: the rest of the file.
    pub fn finish(&mut self) -> Vec<u8> {
        self.bits(0b011, 3);
        self.literal(256);
        self.bits(0, (8 - self.nacc) % 8);
        self.out.extend_from_slice(&(!self.crc).to_le_bytes());
        self.out.extend_from_slice(&self.len.to_le_bytes());
        std::mem::take(&mut self.out)
    }
}

/// All of `data` as one gzip file.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = Gz::new();
    let mut out = gz.write(data, false);
    out.extend(gz.finish());
    out
}

// -- The reader ---------------------------------------------------------------

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    acc: u32,
    n: u32,
}

impl Bits<'_> {
    fn need(&mut self, n: u32) -> Result<u32, String> {
        while self.n < n {
            let b = *self.data.get(self.at).ok_or("the gzip data ends early")?;
            self.at += 1;
            self.acc |= (b as u32) << self.n;
            self.n += 8;
        }
        let v = self.acc & ((1u64 << n) - 1) as u32;
        self.acc = ((self.acc as u64) >> n) as u32;
        self.n -= n;
        Ok(v)
    }
}

/// A canonical Huffman code, as in RFC 1951 3.2.2.
struct Huff {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Huff {
        let mut count = [0u16; 16];
        for l in lengths {
            count[*l as usize] += 1;
        }
        let mut offs = [0u16; 16];
        for i in 1..15 {
            offs[i + 1] = offs[i] + count[i];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, l) in lengths.iter().enumerate() {
            if *l != 0 {
                symbol[offs[*l as usize] as usize] = s as u16;
                offs[*l as usize] += 1;
            }
        }
        Huff { count, symbol }
    }

    fn decode(&self, b: &mut Bits) -> Result<usize, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.need(1)? as i32;
            let count = self.count[len] as i32;
            if code - count < first {
                return Ok(self.symbol[(index + (code - first)) as usize] as usize);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("a bad Huffman code in the gzip data".into())
    }
}

fn over(max: usize) -> String {
    format!("the gzip data inflates to more than {max} bytes")
}

fn block(b: &mut Bits, out: &mut Vec<u8>, lit: &Huff, dist: &Huff, max: usize) -> Result<(), String> {
    loop {
        let s = lit.decode(b)?;
        match s {
            0..=255 => {
                if out.len() >= max {
                    return Err(over(max));
                }
                out.push(s as u8)
            }
            256 => return Ok(()),
            _ => {
                let l = s - 257;
                if l >= 29 {
                    return Err("a bad length in the gzip data".into());
                }
                let len = LEN_BASE[l] as usize + b.need(LEN_EXTRA[l] as u32)? as usize;
                let d = dist.decode(b)?;
                if d >= 30 {
                    return Err("a bad distance in the gzip data".into());
                }
                let back = DIST_BASE[d] as usize + b.need(DIST_EXTRA[d] as u32)? as usize;
                if back > out.len() {
                    return Err("a distance too far back in the gzip data".into());
                }
                if out.len() + len > max {
                    return Err(over(max));
                }
                for _ in 0..len {
                    out.push(out[out.len() - back]);
                }
            }
        }
    }
}

/// The deflate stream in `data`, into `out`. On an error `out` holds what was
/// decoded before it: a cut stream gives everything up to the cut.
fn inflate(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<usize, String> {
    let mut b = Bits { data, at: 0, acc: 0, n: 0 };
    loop {
        let last = b.need(1)?;
        match b.need(2)? {
            0 => {
                b.acc = 0;
                b.n = 0;
                let head = data.get(b.at..b.at + 4).ok_or("the gzip data ends early")?;
                let len = u16::from_le_bytes([head[0], head[1]]) as usize;
                if u16::from_le_bytes([head[2], head[3]]) != !(len as u16) {
                    return Err("a bad stored block in the gzip data".into());
                }
                b.at += 4;
                let body = data.get(b.at..b.at + len).ok_or("the gzip data ends early")?;
                if out.len() + len > max {
                    return Err(over(max));
                }
                out.extend_from_slice(body);
                b.at += len;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                block(&mut b, out, &Huff::new(&l), &Huff::new(&[5u8; 30]), max)?;
            }
            2 => {
                let (nlen, ndist, ncode) = (b.need(5)? as usize + 257, b.need(5)? as usize + 1, b.need(4)? as usize + 4);
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut cl = [0u8; 19];
                for o in ORDER.iter().take(ncode) {
                    cl[*o] = b.need(3)? as u8;
                }
                let clh = Huff::new(&cl);
                let mut lengths = vec![0u8; nlen + ndist];
                let mut i = 0;
                while i < nlen + ndist {
                    let s = clh.decode(&mut b)?;
                    let (v, rep) = match s {
                        0..=15 => (s as u8, 1),
                        16 => (
                            *lengths.get(i.wrapping_sub(1)).ok_or("a bad repeat in the gzip data")?,
                            3 + b.need(2)? as usize,
                        ),
                        17 => (0, 3 + b.need(3)? as usize),
                        _ => (0, 11 + b.need(7)? as usize),
                    };
                    if i + rep > nlen + ndist {
                        return Err("a bad code lengths run in the gzip data".into());
                    }
                    lengths[i..i + rep].fill(v);
                    i += rep;
                }
                block(&mut b, out, &Huff::new(&lengths[..nlen]), &Huff::new(&lengths[nlen..]), max)?;
            }
            _ => return Err("a bad block in the gzip data".into()),
        }
        if last == 1 {
            return Ok(b.at);
        }
    }
}

/// One gzip member at the start of `data`, appended to `out`: the bytes it took.
fn member(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<usize, String> {
    if data.len() < 10 || !is_gzip(data) || data[2] != 8 {
        return Err("not gzip data".into());
    }
    let flags = data[3];
    let mut at = 10;
    let skip = |at: usize, n: usize| {
        if at + n <= data.len() {
            Ok(at + n)
        } else {
            Err("the gzip header ends early".to_string())
        }
    };
    if flags & 4 != 0 {
        let n = u16::from_le_bytes([*data.get(at).unwrap_or(&0), *data.get(at + 1).unwrap_or(&0)]) as usize;
        at = skip(at, 2 + n)?;
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            at += data
                .get(at..)
                .and_then(|r| r.iter().position(|b| *b == 0))
                .ok_or("the gzip header ends early")?
                + 1;
        }
    }
    if flags & 2 != 0 {
        at = skip(at, 2)?;
    }
    let from = out.len();
    let end = at + inflate(&data[at.min(data.len())..], out, max)?;
    let trailer = data.get(end..end + 8).ok_or("the gzip data ends early")?;
    let table = crc_table();
    let crc = !out[from..]
        .iter()
        .fold(0xffff_ffffu32, |c, b| table[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8));
    if trailer[..4] != crc.to_le_bytes() || trailer[4..] != ((out.len() - from) as u32).to_le_bytes() {
        return Err("the gzip checksum does not match".into());
    }
    Ok(end + 8)
}

/// What a gzip file holds, decoded as far as it goes, and the error that
/// stopped it (none for a whole, checked file). Every member, as `gzip -d`
/// reads them; zero bytes after the last member are padding and ignored (as
/// gzip does), any other bytes there are an error; never more than `max` bytes.
pub fn gunzip_partial(data: &[u8], max: usize) -> (Vec<u8>, Option<String>) {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() && !data[at..].iter().all(|b| *b == 0) {
        match member(&data[at..], &mut out, max) {
            Ok(n) => at += n,
            Err(e) => return (out, Some(e)),
        }
    }
    (out, None)
}

/// What a gzip file holds, or why it cannot be read whole.
pub fn gunzip(data: &[u8], max: usize) -> Result<Vec<u8>, String> {
    match gunzip_partial(data, max) {
        (out, None) if !data.is_empty() => Ok(out),
        (_, None) => Err("not gzip data".into()),
        (_, Some(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        (0..4000)
            .flat_map(|i| format!("{{\"type\":\"signal\",\"id\":\"{i}\",\"payload\":{{\"n\":{}}}}}\n", i * 7 % 13).into_bytes())
            .collect()
    }

    #[test]
    fn it_reads_what_it_wrote() {
        let data = sample();
        let z = gzip(&data);
        assert!(z.len() * 4 < data.len(), "{} of {}", z.len(), data.len());
        assert_eq!(gunzip(&z, MAX_INFLATED).expect("reads"), data);
        assert_eq!(gunzip(&gzip(b""), MAX_INFLATED).expect("reads"), b"");
    }

    #[test]
    fn a_synced_write_reads_up_to_the_cut() {
        let mut gz = Gz::new();
        let mut file = Vec::new();
        for i in 0..50 {
            file.extend(gz.write(format!("line {i}\n").as_bytes(), true));
        }
        let (got, why) = gunzip_partial(&file, MAX_INFLATED);
        assert_eq!(got.iter().filter(|b| **b == b'\n').count(), 50);
        assert!(why.is_some(), "no trailer yet");
        // Cut mid-block: every whole line before it.
        let (got, _) = gunzip_partial(&file[..file.len() - 9], MAX_INFLATED);
        assert!(got.ends_with(b"line 48\n"), "{:?}", String::from_utf8_lossy(&got));
    }

    #[test]
    fn it_reads_every_member() {
        let mut two = gzip(b"one\n");
        two.extend(gzip(b"two\n"));
        assert_eq!(gunzip(&two, MAX_INFLATED).expect("reads"), b"one\ntwo\n");
    }

    #[test]
    fn it_refuses_a_bomb() {
        let bomb = gzip(&vec![b'a'; 5_000_000]);
        assert!(bomb.len() < 100_000, "{}", bomb.len());
        let why = gunzip(&bomb, 1_000_000).expect_err("over the limit");
        assert!(why.contains("1000000"), "{why}");
        assert_eq!(gunzip(&bomb, 5_000_000).expect("at the limit").len(), 5_000_000);
        let (part, why) = gunzip_partial(&bomb, 1_000_000);
        assert!(part.len() <= 1_000_000 && why.is_some());
    }

    #[test]
    fn it_ignores_zero_padding_after_the_last_member() {
        let mut padded = gzip(b"one\n");
        padded.extend([0u8; 37]);
        assert_eq!(gunzip(&padded, MAX_INFLATED).expect("reads"), b"one\n");
        padded.push(7);
        assert!(gunzip(&padded, MAX_INFLATED).is_err(), "other trailing bytes are an error");
    }
}
