use std::io::{Error, ErrorKind};
use std::path::Path;

use crate::LauncherResult;

const TAG_END: u8 = 0;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;
const MAX_DEPTH: usize = 512;

#[derive(Debug, Clone, PartialEq)]
enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(Vec<u8>),
    List(u8, Vec<Tag>),
    Compound(Vec<(Vec<u8>, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    fn id(&self) -> u8 {
        match self {
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(..) => TAG_LIST,
            Self::Compound(_) => TAG_COMPOUND,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }

    fn field(&self, name: &str) -> Option<&Tag> {
        match self {
            Self::Compound(fields) => fields
                .iter()
                .find(|(key, _)| key == name.as_bytes())
                .map(|(_, tag)| tag),
            _ => None,
        }
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("servers.dat: {message}"))
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, len: usize) -> std::io::Result<&[u8]> {
        if len > self.bytes.len() {
            return Err(invalid("unexpected end of file"));
        }
        let (head, tail) = self.bytes.split_at(len);
        self.bytes = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> std::io::Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("length checked"))
    }

    fn u8(&mut self) -> std::io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn i32(&mut self) -> std::io::Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    fn len(&mut self, item_size: usize) -> std::io::Result<usize> {
        let len = usize::try_from(self.i32()?).map_err(|_| invalid("negative length"))?;
        if len.saturating_mul(item_size) > self.bytes.len() {
            return Err(invalid("length past end of file"));
        }
        Ok(len)
    }

    fn string(&mut self) -> std::io::Result<Vec<u8>> {
        let len = u16::from_be_bytes(self.array()?) as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn payload(&mut self, id: u8, depth: usize) -> std::io::Result<Tag> {
        if depth > MAX_DEPTH {
            return Err(invalid("nested too deep"));
        }
        Ok(match id {
            1 => Tag::Byte(i8::from_be_bytes(self.array()?)),
            2 => Tag::Short(i16::from_be_bytes(self.array()?)),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(i64::from_be_bytes(self.array()?)),
            5 => Tag::Float(f32::from_be_bytes(self.array()?)),
            6 => Tag::Double(f64::from_be_bytes(self.array()?)),
            7 => {
                let len = self.len(1)?;
                Tag::ByteArray(self.take(len)?.to_vec())
            }
            8 => Tag::String(self.string()?),
            TAG_LIST => {
                let item = self.u8()?;
                let len = self.len(1)?;
                if item == TAG_END && len > 0 {
                    return Err(invalid("list of end tags"));
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.payload(item, depth + 1)?);
                }
                Tag::List(item, items)
            }
            TAG_COMPOUND => {
                let mut fields = Vec::new();
                loop {
                    let field = self.u8()?;
                    if field == TAG_END {
                        break;
                    }
                    let name = self.string()?;
                    fields.push((name, self.payload(field, depth + 1)?));
                }
                Tag::Compound(fields)
            }
            11 => {
                let len = self.len(4)?;
                Tag::IntArray((0..len).map(|_| self.i32()).collect::<Result<_, _>>()?)
            }
            12 => {
                let len = self.len(8)?;
                Tag::LongArray(
                    (0..len)
                        .map(|_| self.array().map(i64::from_be_bytes))
                        .collect::<Result<_, _>>()?,
                )
            }
            _ => return Err(invalid("unknown tag")),
        })
    }
}

fn read_root(bytes: &[u8]) -> std::io::Result<(Vec<u8>, Tag)> {
    let mut reader = Reader { bytes };
    if reader.u8()? != TAG_COMPOUND {
        return Err(invalid("root is not a compound"));
    }
    let name = reader.string()?;
    let root = reader.payload(TAG_COMPOUND, 0)?;
    Ok((name, root))
}

fn write_string(out: &mut Vec<u8>, value: &[u8]) -> std::io::Result<()> {
    let len = u16::try_from(value.len()).map_err(|_| invalid("string too long"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value);
    Ok(())
}

fn write_len(out: &mut Vec<u8>, len: usize) -> std::io::Result<()> {
    let len = i32::try_from(len).map_err(|_| invalid("list too long"))?;
    out.extend_from_slice(&len.to_be_bytes());
    Ok(())
}

fn write_payload(out: &mut Vec<u8>, tag: &Tag) -> std::io::Result<()> {
    match tag {
        Tag::Byte(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::Short(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::Int(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::Long(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::Float(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::Double(value) => out.extend_from_slice(&value.to_be_bytes()),
        Tag::ByteArray(value) => {
            write_len(out, value.len())?;
            out.extend_from_slice(value);
        }
        Tag::String(value) => write_string(out, value)?,
        Tag::List(item, items) => {
            out.push(*item);
            write_len(out, items.len())?;
            for entry in items {
                write_payload(out, entry)?;
            }
        }
        Tag::Compound(fields) => {
            for (name, field) in fields {
                out.push(field.id());
                write_string(out, name)?;
                write_payload(out, field)?;
            }
            out.push(TAG_END);
        }
        Tag::IntArray(values) => {
            write_len(out, values.len())?;
            for value in values {
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
        Tag::LongArray(values) => {
            write_len(out, values.len())?;
            for value in values {
                out.extend_from_slice(&value.to_be_bytes());
            }
        }
    }
    Ok(())
}

fn write_root(name: &[u8], root: &Tag) -> std::io::Result<Vec<u8>> {
    let mut out = vec![TAG_COMPOUND];
    write_string(&mut out, name)?;
    write_payload(&mut out, root)?;
    Ok(out)
}

fn server_key(server: &Tag) -> Option<Vec<u8>> {
    match server.field("ip")? {
        Tag::String(ip) => Some(ip.trim_ascii().to_ascii_lowercase()),
        _ => None,
    }
}

fn servers(root: &Tag) -> std::io::Result<&[Tag]> {
    match root.field("servers") {
        None => Ok(&[]),
        Some(Tag::List(TAG_COMPOUND | TAG_END, items)) => Ok(items),
        Some(_) => Err(invalid("servers is not a list of compounds")),
    }
}

fn merge(dest: &[u8], src: &[u8]) -> std::io::Result<Option<(Vec<u8>, usize)>> {
    let (_, src_root) = read_root(src)?;
    let (dest_name, mut dest_root) = read_root(dest)?;

    let mut known: Vec<Vec<u8>> = servers(&dest_root)?.iter().filter_map(server_key).collect();
    let mut added = Vec::new();
    for server in servers(&src_root)? {
        let Some(key) = server_key(server) else {
            continue;
        };
        if !known.contains(&key) {
            known.push(key);
            added.push(server.clone());
        }
    }
    if added.is_empty() {
        return Ok(None);
    }

    let count = added.len();
    let Tag::Compound(fields) = &mut dest_root else {
        unreachable!("read_root only returns compounds");
    };
    match fields.iter_mut().find(|(key, _)| key == b"servers") {
        Some((_, Tag::List(item, items))) => {
            *item = TAG_COMPOUND;
            items.extend(added);
        }
        Some(_) => return Err(invalid("servers is not a list of compounds")),
        None => fields.push((b"servers".to_vec(), Tag::List(TAG_COMPOUND, added))),
    }
    Ok(Some((write_root(&dest_name, &dest_root)?, count)))
}

pub(crate) async fn merge_servers_file(src: &Path, dest: &Path) -> LauncherResult<usize> {
    let src_bytes = polyio::read(src).await?;
    let dest_bytes = polyio::read(dest).await?;
    let Some((merged, added)) = merge(&dest_bytes, &src_bytes)? else {
        return Ok(0);
    };

    let backup = dest.with_file_name("servers.dat.bak");
    let staged = dest.with_file_name(".servers.dat.oc-import");
    polyio::write(&backup, &dest_bytes).await?;
    polyio::write(&staged, merged).await?;
    if let Err(err) = polyio::rename(&staged, dest).await {
        let _ = polyio::remove_file(&staged).await;
        return Err(err.into());
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn named(out: &mut Vec<u8>, id: u8, name: &str) {
        out.push(id);
        string(out, name);
    }

    fn server(name: &str, ip: &str, icon: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(icon) = icon {
            named(&mut out, 8, "icon");
            string(&mut out, icon);
        }
        named(&mut out, 8, "ip");
        string(&mut out, ip);
        named(&mut out, 8, "name");
        string(&mut out, name);
        named(&mut out, 1, "acceptTextures");
        out.push(1);
        out.push(0);
        out
    }

    fn servers_dat(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        named(&mut out, 10, "");
        named(&mut out, 9, "servers");
        out.push(if entries.is_empty() { 0 } else { 10 });
        out.extend_from_slice(&(entries.len() as i32).to_be_bytes());
        for entry in entries {
            out.extend_from_slice(entry);
        }
        out.push(0);
        out
    }

    fn names(bytes: &[u8]) -> Vec<String> {
        let (_, root) = read_root(bytes).unwrap();
        servers(&root)
            .unwrap()
            .iter()
            .map(|server| match server.field("name") {
                Some(Tag::String(name)) => String::from_utf8(name.clone()).unwrap(),
                _ => panic!("server without a name"),
            })
            .collect()
    }

    #[test]
    fn a_vanilla_servers_dat_round_trips_byte_for_byte() {
        let bytes = servers_dat(&[
            server("Hypixel", "mc.hypixel.net", Some("iVBORw0KGgo=")),
            server("Home", "192.168.1.20:25565", None),
        ]);
        let (name, root) = read_root(&bytes).unwrap();
        assert_eq!(write_root(&name, &root).unwrap(), bytes);
    }

    #[test]
    fn only_servers_with_a_new_address_are_added() {
        let dest = servers_dat(&[
            server("My Hypixel", "MC.Hypixel.net ", None),
            server("Realm", "realm.example", None),
        ]);
        let src = servers_dat(&[
            server("Hypixel", "mc.hypixel.net", Some("iVBORw0KGgo=")),
            server("Friends", "friends.example:25570", Some("iVBORw0KGgo=")),
            server("Friends again", "friends.example:25570", None),
        ]);

        let (merged, added) = merge(&dest, &src).unwrap().unwrap();

        assert_eq!(added, 1);
        assert_eq!(names(&merged), vec!["My Hypixel", "Realm", "Friends"]);
        let (_, before) = read_root(&dest).unwrap();
        let (_, after) = read_root(&merged).unwrap();
        assert_eq!(servers(&after).unwrap()[..2], *servers(&before).unwrap());
    }

    #[test]
    fn an_empty_list_takes_the_new_servers() {
        let (merged, added) = merge(
            &servers_dat(&[]),
            &servers_dat(&[server("A", "a.example", None)]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(added, 1);
        assert_eq!(names(&merged), vec!["A"]);
    }

    #[test]
    fn nothing_new_means_nothing_is_written() {
        let dest = servers_dat(&[server("A", "a.example", None)]);
        assert!(merge(&dest, &dest).unwrap().is_none());
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_guess() {
        let good = servers_dat(&[server("A", "a.example", None)]);
        assert!(merge(&good, &good[..good.len() - 3]).is_err());
        assert!(merge(&good[..5], &good).is_err());
        assert!(merge(&[9, 0, 0, 0], &good).is_err());
    }

    #[tokio::test]
    async fn the_merge_keeps_a_backup_and_leaves_no_temp_file() {
        let dir = polyio::tempdir().await.expect("dir");
        let (src, dest) = (
            dir.dir_path().join("old.dat"),
            dir.dir_path().join("servers.dat"),
        );
        let mine = servers_dat(&[server("Mine", "mine.example", None)]);
        std::fs::write(&src, servers_dat(&[server("Old", "old.example", None)])).unwrap();
        std::fs::write(&dest, &mine).unwrap();

        assert_eq!(merge_servers_file(&src, &dest).await.unwrap(), 1);

        assert_eq!(names(&std::fs::read(&dest).unwrap()), vec!["Mine", "Old"]);
        assert_eq!(
            std::fs::read(dir.dir_path().join("servers.dat.bak")).unwrap(),
            mine
        );
        let mut left: Vec<_> = std::fs::read_dir(dir.dir_path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, vec!["old.dat", "servers.dat", "servers.dat.bak"]);
    }
}
