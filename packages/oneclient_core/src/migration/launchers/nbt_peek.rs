//! Just enough NBT to read the server list out of an uncompressed
//! `servers.dat`, for counting it on the import screens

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

/// The addresses in a `servers.dat`, in the order the game lists them;
/// `None` when the file is not the uncompressed NBT the game writes
pub(super) fn server_addresses(bytes: &[u8]) -> Option<Vec<String>> {
    let mut reader = Reader { bytes, at: 0 };
    if reader.u8()? != TAG_COMPOUND {
        return None;
    }
    reader.string()?;
    loop {
        let tag = reader.u8()?;
        if tag == TAG_END {
            // No list at all: an empty server list
            return Some(Vec::new());
        }
        let name = reader.string()?;
        if tag == TAG_LIST && name == "servers" {
            let inner = reader.u8()?;
            let n = reader.len()?;
            if n > 0 && inner != TAG_COMPOUND {
                return None;
            }
            let mut found = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                if let Some(ip) = reader.server_ip()? {
                    found.push(ip);
                }
            }
            return Some(found);
        }
        reader.skip_payload(tag, 0)?;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u16).to_be_bytes());
        out.extend(text.as_bytes());
    }

    /// An uncompressed `servers.dat` the way the game writes it; one joined
    /// directly goes by "Minecraft Server"
    pub(crate) fn servers_dat(servers: &[(&str, &str)]) -> Vec<u8> {
        let mut out = vec![TAG_COMPOUND];
        string(&mut out, "");
        out.push(TAG_LIST);
        string(&mut out, "servers");
        out.push(TAG_COMPOUND);
        out.extend((servers.len() as i32).to_be_bytes());
        for (name, ip) in servers {
            out.push(TAG_BYTE);
            string(&mut out, "hidden");
            out.push(u8::from(*name == "Minecraft Server"));
            out.push(TAG_STRING);
            string(&mut out, "name");
            string(&mut out, name);
            out.push(TAG_STRING);
            string(&mut out, "ip");
            string(&mut out, ip);
            out.push(TAG_BYTE_ARRAY);
            string(&mut out, "icon_bytes");
            out.extend(3_i32.to_be_bytes());
            out.extend([1, 2, 3]);
            out.push(TAG_END);
        }
        out.push(TAG_END);
        out
    }

    #[test]
    fn reads_every_address_in_order() {
        assert_eq!(server_addresses(&servers_dat(&[])), Some(Vec::new()));
        assert_eq!(
            server_addresses(&servers_dat(&[("Hypixel", "mc.hypixel.net")])),
            Some(vec!["mc.hypixel.net".to_string()])
        );
        assert_eq!(
            server_addresses(&servers_dat(&[("Minecraft Server", "direct.example")])),
            Some(Vec::new())
        );
        let many: Vec<(String, String)> = (0..40)
            .map(|i| (format!("Server {i}"), format!("play{i}.example.org")))
            .collect();
        let refs: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let read = server_addresses(&servers_dat(&refs)).unwrap();
        assert_eq!(read.len(), 40);
        assert_eq!(read[39], "play39.example.org");
    }

    #[test]
    fn a_broken_or_compressed_file_is_not_guessed_at() {
        let whole = servers_dat(&[("A", "a.example"), ("B", "b.example")]);
        assert_eq!(server_addresses(&whole[..whole.len() - 6]), None);
        assert_eq!(server_addresses(&[0x1f, 0x8b, 8, 0, 0]), None);
        assert_eq!(server_addresses(&[]), None);
    }
}
