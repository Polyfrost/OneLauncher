//! Just enough NBT to read the server list out of an uncompressed
//! `servers.dat`, for counting it on the import screens and for keeping the
//! servers of two lists

use std::ops::Range;

const TAG_END: u8 = 0;
const TAG_BYTE: u8 = 1;
const TAG_SHORT: u8 = 2;
const TAG_INT: u8 = 3;
const TAG_LONG: u8 = 4;
const TAG_FLOAT: u8 = 5;
const TAG_DOUBLE: u8 = 6;
const TAG_BYTE_ARRAY: u8 = 7;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;
const TAG_INT_ARRAY: u8 = 11;
const TAG_LONG_ARRAY: u8 = 12;

/// Deep enough for any real `servers.dat`; protects against a crafted file
const MAX_DEPTH: usize = 32;

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn i32(&mut self) -> Option<i32> {
        self.take(4)
            .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn len(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }

    fn string(&mut self) -> Option<String> {
        let len = usize::from(self.u16()?);
        // Java's modified UTF-8 differs only for NUL and supplementary
        // characters; lossy is close enough for an address
        Some(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    fn skip_payload(&mut self, tag: u8, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        match tag {
            TAG_BYTE => self.take(1).map(drop),
            TAG_SHORT => self.take(2).map(drop),
            TAG_INT | TAG_FLOAT => self.take(4).map(drop),
            TAG_LONG | TAG_DOUBLE => self.take(8).map(drop),
            TAG_BYTE_ARRAY => {
                let n = self.len()?;
                self.take(n).map(drop)
            }
            TAG_STRING => self.string().map(drop),
            TAG_LIST => {
                let inner = self.u8()?;
                let n = self.len()?;
                for _ in 0..n {
                    self.skip_payload(inner, depth + 1)?;
                }
                Some(())
            }
            TAG_COMPOUND => loop {
                let inner = self.u8()?;
                if inner == TAG_END {
                    return Some(());
                }
                self.string()?;
                self.skip_payload(inner, depth + 1)?;
            },
            TAG_INT_ARRAY => {
                let n = self.len()?;
                self.take(n.checked_mul(4)?).map(drop)
            }
            TAG_LONG_ARRAY => {
                let n = self.len()?;
                self.take(n.checked_mul(8)?).map(drop)
            }
            _ => None,
        }
    }

    /// The `ip` of one server entry the game lists, skipping everything else
    /// in it. Addresses joined directly are kept too, marked `hidden`
    fn server_ip(&mut self) -> Option<Option<String>> {
        let mut ip = None;
        let mut hidden = false;
        loop {
            let tag = self.u8()?;
            if tag == TAG_END {
                return Some(ip.filter(|_| !hidden));
            }
            let name = self.string()?;
            if tag == TAG_STRING && name == "ip" {
                ip = Some(self.string()?);
            } else if tag == TAG_BYTE && name == "hidden" {
                hidden = self.u8()? != 0;
            } else {
                self.skip_payload(tag, 1)?;
            }
        }
    }
}

struct ServerList {
    count_at: usize,
    end: usize,
    entries: Vec<(Range<usize>, Option<String>)>,
}

/// The addresses in a `servers.dat`, in the order the game lists them;
/// `None` when the file is not the uncompressed NBT the game writes
pub(super) fn server_addresses(bytes: &[u8]) -> Option<Vec<String>> {
    let entries = server_list(bytes)?.map_or_else(Vec::new, |list| list.entries);
    Some(entries.into_iter().filter_map(|(_, ip)| ip).collect())
}

/// `list` with the servers only `other` has, and its hidden ones, added at
/// its end; `None` when there are none, or either file can't be read
pub(super) fn with_servers_of(list: &[u8], other: &[u8]) -> Option<Vec<u8>> {
    let into = server_list(list)??;
    let from = server_list(other)??;
    let known = |ip: &String| {
        into.entries
            .iter()
            .any(|(_, there)| there.as_ref().is_some_and(|t| t.eq_ignore_ascii_case(ip)))
    };
    let missing: Vec<&Range<usize>> = from
        .entries
        .iter()
        .filter(|(entry, ip)| match ip {
            Some(ip) => !known(ip),
            None => !into
                .entries
                .iter()
                .any(|(there, _)| list[there.clone()] == other[entry.clone()]),
        })
        .map(|(entry, _)| entry)
        .collect();
    if into.entries.is_empty() || missing.is_empty() {
        return None;
    }
    let count = i32::try_from(into.entries.len() + missing.len()).ok()?;
    let mut out = list[..into.count_at].to_vec();
    out.extend(count.to_be_bytes());
    out.extend(&list[into.count_at + 4..into.end]);
    for entry in missing {
        out.extend(&other[entry.clone()]);
    }
    out.extend(&list[into.end..]);
    Some(out)
}

/// `Some(None)` for a readable file without a list
fn server_list(bytes: &[u8]) -> Option<Option<ServerList>> {
    let mut reader = Reader { bytes, at: 0 };
    if reader.u8()? != TAG_COMPOUND {
        return None;
    }
    reader.string()?;
    loop {
        let tag = reader.u8()?;
        if tag == TAG_END {
            return Some(None);
        }
        let name = reader.string()?;
        if tag == TAG_LIST && name == "servers" {
            let inner = reader.u8()?;
            let count_at = reader.at;
            let n = reader.len()?;
            if n > 0 && inner != TAG_COMPOUND {
                return None;
            }
            let mut entries = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let start = reader.at;
                let ip = reader.server_ip()?;
                entries.push((start..reader.at, ip));
            }
            return Some(Some(ServerList {
                count_at,
                end: reader.at,
                entries,
            }));
        }
        reader.skip_payload(tag, 0)?;
    }
}
