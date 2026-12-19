//! Files that fill a memory or keep its content, for `mem load` and `mem save`: words in
//! hexadecimal or binary (as `$readmemh` and `$readmemb` take them, and as ModelSim's `mti`
//! format lists them), Intel HEX, and Altera MIF.
//!
//! A word is one byte per bit, as the kernel has them: 2 for `0`, 3 for `1`, 1 for `X`, 4
//! for `Z`, the leftmost bit first.

/// A word at an address.
pub type Cell = (i64, Vec<u8>);

pub const FORMATS: [&str; 5] = ["mti", "hex", "bin", "intelhex", "mif"];

/// The format of a file when none is given: by what it holds.
pub fn guess(text: &str) -> &'static str {
    let upper = text.to_ascii_uppercase();
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    match first {
        _ if upper.contains("CONTENT") && upper.contains("BEGIN") => "mif",
        Some(line) if line.starts_with(':') => "intelhex",
        _ => "mti",
    }
}

/// The bits of a number written in a radix of 2, 8 or 16, `x` and `z` included; `None` for
/// what is not a digit. Radix 10 takes a number without `x` or `z`.
fn bits(digits: &str, radix: u32, width: usize) -> Option<Vec<u8>> {
    let mut out = vec![];
    if radix == 10 {
        let n = digits.parse::<i128>().ok()?;
        out.extend((0..128).rev().map(|i| 2 + ((n >> i) & 1) as u8));
    } else {
        let per = radix.trailing_zeros() as usize;
        for c in digits.chars().filter(|c| *c != '_') {
            match c.to_ascii_lowercase() {
                'x' => out.extend(std::iter::repeat_n(1, per)),
                'z' => out.extend(std::iter::repeat_n(4, per)),
                c => {
                    let v = c.to_digit(radix)?;
                    out.extend((0..per).rev().map(|i| 2 + ((v >> i) & 1) as u8));
                }
            }
        }
    }
    // Shorter than the memory's word: extended with 0; longer: its left is lost.
    let mut word = vec![2; width.saturating_sub(out.len())];
    word.extend_from_slice(&out[out.len().saturating_sub(width)..]);
    Some(word)
}

fn radix_of(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "h" | "hex" | "hexadecimal" => Some(16),
        "b" | "bin" | "binary" => Some(2),
        "o" | "oct" | "octal" => Some(8),
        "d" | "dec" | "decimal" | "u" | "uns" | "unsigned" => Some(10),
        _ => None,
    }
}

/// The words of a file, each with its address; those without one follow from `start`.
/// A range of MIF addresses stops at `last`, the last address of the memory.
pub fn read(
    text: &str,
    format: &str,
    width: usize,
    start: i64,
    last: i64,
) -> Result<Vec<Cell>, String> {
    match format {
        "mif" => mif(text, width, last),
        "intelhex" => intel(text, width),
        "mti" | "hex" | "bin" => words(text, if format == "bin" { 2 } else { 16 }, width, start),
        _ => Err(format!(
            "unknown format `{format}`: one of {}",
            FORMATS.join(", ")
        )),
    }
}

/// Words separated by blanks; `@<hex>` (Verilog) or `<address>:` (ModelSim) gives the address
/// of the next one; `//` and `#` start a comment. A ModelSim header (`// format=mti
/// addressradix=d dataradix=h ...`) gives the radixes.
fn words(text: &str, mut radix: u32, width: usize, start: i64) -> Result<Vec<Cell>, String> {
    let (mut address, mut address_radix, mut cells) = (start, 16, vec![]);
    for (n, line) in text.lines().enumerate() {
        if let Some(header) = line.trim().strip_prefix("//") {
            for (key, value) in header.split_whitespace().filter_map(|w| w.split_once('=')) {
                match key {
                    "addressradix" => address_radix = radix_of(value).unwrap_or(address_radix),
                    "dataradix" => radix = radix_of(value).unwrap_or(radix),
                    _ => {}
                }
            }
        }
        let code = line.split("//").next().unwrap_or_default();
        let code = code.split('#').next().unwrap_or_default();
        let bad = |what: &str| format!("line {}: `{what}` is not a number", n + 1);
        for word in code.split_whitespace() {
            let at = match (word.strip_prefix('@'), word.strip_suffix(':')) {
                (Some(a), _) => Some((a, 16)),
                (_, Some(a)) => Some((a, address_radix)),
                _ => None,
            };
            if let Some((a, radix)) = at {
                address = i64::from_str_radix(a, radix).map_err(|_| bad(word))?;
                continue;
            }
            cells.push((address, bits(word, radix, width).ok_or_else(|| bad(word))?));
            address += 1;
        }
    }
    Ok(cells)
}

/// Altera MIF: `ADDRESS_RADIX` and `DATA_RADIX`, then between `CONTENT BEGIN` and `END`
/// lines as `addr : word;`, `addr : w0 w1 w2;` and `[from..to] : word;`. Comments are
/// `-- ...` and `% ... %`.
fn mif(text: &str, width: usize, last: i64) -> Result<Vec<Cell>, String> {
    let mut clean = String::new();
    for line in text.lines() {
        let line = line.split("--").next().unwrap_or_default();
        // Between two `%`: a comment.
        let kept = line.split('%').step_by(2);
        clean.extend(kept.chain(["\n"]));
    }
    let (mut address_radix, mut radix, mut inside, mut cells) = (16, 16, false, vec![]);
    for statement in clean.split(';').map(str::trim) {
        let upper = statement.to_ascii_uppercase();
        let bad = || format!("MIF: cannot read `{statement}`");
        if let Some((key, value)) = upper.split_once('=') {
            let value = radix_of(value.trim());
            match key.trim() {
                "ADDRESS_RADIX" => address_radix = value.ok_or_else(bad)?,
                "DATA_RADIX" => radix = value.ok_or_else(bad)?,
                _ => {}
            }
            continue;
        }
        let statement = match upper.find("BEGIN") {
            Some(at) if !inside => {
                inside = true;
                statement[at + 5..].trim()
            }
            _ => statement,
        };
        if !inside || statement.is_empty() || statement.eq_ignore_ascii_case("END") {
            continue;
        }
        let (at, data) = statement.split_once(':').ok_or_else(bad)?;
        let address = |a: &str| i64::from_str_radix(a.trim(), address_radix).map_err(|_| bad());
        let data: Vec<&str> = data.split_whitespace().collect();
        let word = |d: &str| bits(d, radix, width).ok_or_else(bad);
        match at
            .trim()
            .strip_prefix('[')
            .and_then(|r| r.strip_suffix(']'))
        {
            // A range: the words again and again until it is full.
            Some(range) => {
                let (from, to) = range.split_once("..").ok_or_else(bad)?;
                let (from, to) = (address(from)?, address(to)?.min(last));
                if data.is_empty() || to - from > 1 << 28 {
                    return Err(bad());
                }
                for (a, d) in (from..=to).zip(data.iter().cycle()) {
                    cells.push((a, word(d)?));
                }
            }
            None => {
                let from = address(at)?;
                for (a, d) in (from..).zip(&data) {
                    cells.push((a, word(d)?));
                }
            }
        }
    }
    match inside {
        true => Ok(cells),
        false => Err("MIF: no `CONTENT BEGIN`".into()),
    }
}

/// How many bytes of an Intel HEX file make a word.
fn bytes_per(width: usize) -> usize {
    width.div_ceil(8).max(1)
}

/// Intel HEX: records `:LLAAAATT<data>CC`, checked by their sum. A word of more than 8 bits
/// is `bytes_per` bytes, the first the most significant, and the address counts words, as
/// Quartus writes memories.
fn intel(text: &str, width: usize) -> Result<Vec<Cell>, String> {
    let (per, mut base, mut cells) = (bytes_per(width), 0i64, vec![]);
    for (n, line) in text.lines().map(str::trim).enumerate() {
        let bad = |why: &str| format!("Intel HEX line {}: {why}", n + 1);
        let Some(record) = line.strip_prefix(':') else {
            if line.is_empty() {
                continue;
            }
            return Err(bad("no `:`"));
        };
        let byte = |i: usize| {
            let digits = record.get(2 * i..2 * i + 2);
            digits.and_then(|d| u8::from_str_radix(d, 16).ok())
        };
        let bytes = (0..record.len() / 2).map(byte).collect::<Option<Vec<u8>>>();
        let bytes = bytes.ok_or_else(|| bad("not hexadecimal"))?;
        if bytes.len() < 5 || bytes.len() != bytes[0] as usize + 5 {
            return Err(bad("wrong length"));
        }
        if bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
            return Err(bad("wrong checksum"));
        }
        let (address, data) = (
            i64::from(bytes[1]) << 8 | i64::from(bytes[2]),
            &bytes[4..bytes.len() - 1],
        );
        let upper = |shift| data.iter().fold(0i64, |n, b| n << 8 | i64::from(*b)) << shift;
        match bytes[3] {
            0 => {
                for (i, word) in data.chunks(per).enumerate() {
                    let digits: String = word.iter().map(|b| format!("{b:02x}")).collect();
                    let word = bits(&digits, 16, width).ok_or_else(|| bad("not a word"))?;
                    cells.push((base + address + i as i64, word));
                }
            }
            1 => break,
            2 => base = upper(4),
            4 => base = upper(16),
            // Start addresses: of no use to a memory.
            3 | 5 => {}
            _ => return Err(bad("unknown record type")),
        }
    }
    Ok(cells)
}

/// A word in hexadecimal or binary digits; `x` where a digit is not known.
fn digits(word: &[u8], radix: u32) -> String {
    let per = radix.trailing_zeros() as usize;
    let lead = (per - word.len() % per) % per;
    let padded: Vec<u8> = std::iter::repeat_n(2, lead)
        .chain(word.iter().copied())
        .collect();
    let digit = |bits: &[u8]| match bits {
        b if b.iter().all(|b| matches!(b, 2 | 3)) => {
            let v = b.iter().fold(0, |v, b| v << 1 | u32::from(*b == 3));
            std::char::from_digit(v, radix).unwrap_or('x')
        }
        b if b.iter().all(|b| *b == 4) => 'z',
        _ => 'x',
    };
    padded.chunks(per).map(digit).collect()
}

/// The text of a file that holds `cells`, which follow each other from the first address.
pub fn write(format: &str, width: usize, cells: &[Cell]) -> Result<String, String> {
    let first = cells.first().map_or(0, |c| c.0);
    let mut out = String::new();
    match format {
        "mti" => {
            out.push_str("// memory data file (do not edit the following line - required for mem load use)\n");
            out.push_str("// format=mti addressradix=h dataradix=h version=1.0 wordsperline=8\n");
            for row in cells.chunks(8) {
                let words: Vec<String> = row.iter().map(|c| digits(&c.1, 16)).collect();
                out.push_str(&format!("{:x}: {}\n", row[0].0, words.join(" ")));
            }
        }
        "hex" | "bin" => {
            let radix = if format == "bin" { 2 } else { 16 };
            out.push_str(&format!("@{first:x}\n"));
            cells
                .iter()
                .for_each(|c| out.push_str(&(digits(&c.1, radix) + "\n")));
        }
        "mif" => {
            out.push_str(&format!("DEPTH = {};\nWIDTH = {width};\n", cells.len()));
            out.push_str("ADDRESS_RADIX = HEX;\nDATA_RADIX = HEX;\nCONTENT BEGIN\n");
            for (address, word) in cells {
                out.push_str(&format!(
                    "  {address:X} : {};\n",
                    digits(word, 16).to_uppercase()
                ));
            }
            out.push_str("END;\n");
        }
        "intelhex" => {
            let per = bytes_per(width);
            if cells
                .iter()
                .any(|c| c.1.iter().any(|b| !matches!(b, 2 | 3)))
            {
                return Err("Intel HEX cannot hold X or Z: save as mti, hex, bin or mif".into());
            }
            let mut record = |kind: u8, address: u16, data: &[u8]| {
                let mut bytes = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
                bytes.extend_from_slice(data);
                let sum = bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
                bytes.push(sum.wrapping_neg());
                let text: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
                out.push_str(&format!(":{text}\n"));
            };
            let mut upper = 0;
            // A record holds whole words, sixteen bytes at most.
            for row in cells.chunks((16 / per).max(1)) {
                let address = row[0].0;
                if address >> 16 != upper {
                    upper = address >> 16;
                    record(4, 0, &[(upper >> 8) as u8, upper as u8]);
                }
                let mut data = vec![];
                for (_, word) in row {
                    let hex = digits(word, 16);
                    let hex = format!("{hex:0>size$}", size = per * 2);
                    let byte = |i: usize| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16);
                    data.extend((0..per).filter_map(|i| byte(i).ok()));
                }
                record(0, address as u16, &data);
            }
            record(1, 0, &[]);
        }
        _ => {
            return Err(format!(
                "unknown format `{format}`: one of {}",
                FORMATS.join(", ")
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(n: u32, width: usize) -> Vec<u8> {
        (0..width).rev().map(|i| 2 + ((n >> i) & 1) as u8).collect()
    }

    #[test]
    fn every_format_comes_back() {
        // Twelve bits: a word of two bytes in Intel HEX, three digits elsewhere.
        let cells: Vec<Cell> = (0..40)
            .map(|i| (0xfff0 + i, word(i as u32 * 97, 12)))
            .collect();
        for format in FORMATS {
            let text = write(format, 12, &cells).unwrap();
            assert_eq!(
                guess(&text),
                if format == "hex" || format == "bin" {
                    "mti"
                } else {
                    format
                }
            );
            assert_eq!(
                read(&text, format, 12, 0, i64::MAX).unwrap(),
                cells,
                "{format}\n{text}"
            );
        }
    }

    #[test]
    fn files_of_other_tools() {
        // As `$readmemh` takes it.
        let cells = read("// rom\n00 a5\n@10 3c x1 # end\n", "hex", 8, 0, i64::MAX).unwrap();
        let x1 = [vec![1; 4], word(1, 4)].concat();
        assert_eq!(
            cells,
            [
                (0, word(0, 8)),
                (1, word(0xa5, 8)),
                (16, word(0x3c, 8)),
                (17, x1)
            ]
        );
        // A MIF with a range, several words on a line and both kinds of comment.
        let mif = "-- rom\nDEPTH = 8; WIDTH = 8;\nADDRESS_RADIX = DEC; % of addresses %\n\
                   DATA_RADIX = HEX;\nCONTENT\nBEGIN\n[0..2] : FF;\n3 : 01 02;\n7 : A5;\nEND;\n";
        let cells = read(mif, guess(mif), 8, 0, i64::MAX).unwrap();
        let wanted = [(0, 0xff), (1, 0xff), (2, 0xff), (3, 1), (4, 2), (7, 0xa5)];
        assert_eq!(cells, wanted.map(|(a, v)| (a, word(v, 8))));
        // Intel HEX of bytes, with an upper address, then a wrong checksum.
        let hex = ":020000040001F9\n:0300100001027F6B\n:00000001FF\n";
        let cells = read(hex, guess(hex), 8, 0, i64::MAX).unwrap();
        let wanted = [(0x10010, 1), (0x10011, 2), (0x10012, 0x7f)];
        assert_eq!(cells, wanted.map(|(a, v)| (a, word(v, 8))));
        assert!(read(":0300100001027F6C\n", "intelhex", 8, 0, i64::MAX).is_err());
        assert!(read("12 zz gg", "hex", 8, 0, i64::MAX).is_err());
        // A range of a MIF stops at the end of the memory.
        let wide = "CONTENT BEGIN [0..FFFFFFF] : 1; END;";
        assert_eq!(read(wide, "mif", 8, 0, 3).unwrap().len(), 4);
    }
}
