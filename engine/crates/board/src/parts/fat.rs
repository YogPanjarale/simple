//! A fresh memory card with files on it: one FAT16 partition, as a camera or a PC would
//! format a small card. Only for filling a card before it is used.
//! Layout, long names included: Microsoft FAT specification, version 1.03.

const START: usize = 2048;
/// 64 MB.
const SECTORS: usize = 131_072;
const PER_CLUSTER: usize = 4;
const FAT_SECTORS: usize = 128;
const ROOT_SECTORS: usize = 32;
const ROOT: usize = START + 1 + 2 * FAT_SECTORS;
const DATA: usize = ROOT + ROOT_SECTORS;
/// Bytes of a directory entry, and of one cluster.
const ENTRY: usize = 32;
const CLUSTER: usize = 512 * PER_CLUSTER;
/// 1 January 2026, 12:00.
const DATE: u16 = (46 << 9) | (1 << 5) | 1;
const TIME: u16 = 12 << 11;

/// `CUBE.GCO` as the eleven bytes of a directory entry.
fn short_name(name: &str) -> Result<[u8; 11], String> {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let allowed = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-~!#$%&()@^{}".contains(&byte))
    };
    if name.ends_with('.')
        || stem.is_empty()
        || stem.len() > 8
        || extension.len() > 3
        || !allowed(stem)
        || !allowed(extension)
    {
        return Err(format!("{name:?} is no file name of 8 letters, a dot and 3 letters"));
    }
    let mut entry = [b' '; 11];
    entry[..stem.len()].copy_from_slice(stem.to_ascii_uppercase().as_bytes());
    entry[8..8 + extension.len()].copy_from_slice(extension.to_ascii_uppercase().as_bytes());
    Ok(entry)
}

fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
    image[at..at + bytes.len()].copy_from_slice(bytes);
}

enum Node<'a> {
    File(&'a [u8]),
    Folder(Vec<(&'a str, Node<'a>)>),
}

/// The files as a tree; `/` in a name makes a folder.
fn tree(files: &[(String, Vec<u8>)]) -> Result<Vec<(&str, Node<'_>)>, String> {
    let mut root = Vec::new();
    for (path, data) in files {
        let mut folder = &mut root;
        let mut names = path.split('/').peekable();
        while let Some(name) = names.next() {
            let at = folder
                .iter()
                .position(|item: &(&str, Node)| item.0.eq_ignore_ascii_case(name));
            if names.peek().is_none() {
                if at.is_some() {
                    return Err(format!("{path:?} is on the card twice"));
                }
                folder.push((name, Node::File(data)));
                break;
            }
            let at = at.unwrap_or_else(|| {
                folder.push((name, Node::Folder(Vec::new())));
                folder.len() - 1
            });
            folder = match &mut folder[at].1 {
                Node::Folder(inner) => inner,
                Node::File(_) => return Err(format!("{path:?}: {name:?} is a file and a folder")),
            };
        }
    }
    Ok(root)
}

/// A name that does not fit in eleven bytes is written in full before its short entry.
fn long_name(name: &str) -> Result<Vec<u16>, String> {
    let units: Vec<u16> = name.encode_utf16().collect();
    if name.is_empty()
        || units.len() > 255
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return Err(format!("{name:?} is no file name"));
    }
    Ok(units)
}

/// `LONGNA~1.TXT`: what a long name is called where only eleven bytes are read.
fn alias(name: &str, taken: &[[u8; 11]]) -> [u8; 11] {
    let plain = |text: &str| -> Vec<u8> {
        text.chars()
            .filter(|&c| c != ' ' && c != '.')
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase() as u8
                } else {
                    b'_'
                }
            })
            .collect()
    };
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let (stem, extension) = (plain(stem), plain(extension));
    (1u32..)
        .map(|number| {
            let tail = format!("~{number}");
            let keep = stem.len().min(8 - tail.len()).min(6);
            let mut entry = [b' '; 11];
            entry[..keep].copy_from_slice(&stem[..keep]);
            entry[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
            let length = extension.len().min(3);
            entry[8..8 + length].copy_from_slice(&extension[..length]);
            entry
        })
        .find(|entry| !taken.contains(entry))
        .expect("fewer files than numbers")
}

/// The entries that hold a long name, last part first (specification, long directory entries).
fn long_entries(units: &[u16], short: &[u8; 11]) -> Vec<[u8; ENTRY]> {
    let sum = short
        .iter()
        .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte));
    let mut text = units.to_vec();
    if !text.len().is_multiple_of(13) {
        text.push(0);
    }
    text.resize(text.len().div_ceil(13) * 13, 0xffff);
    let mut entries: Vec<_> = text
        .chunks(13)
        .enumerate()
        .map(|(index, part)| {
            let mut entry = [0; ENTRY];
            entry[0] = index as u8 + 1;
            entry[11] = 0x0f;
            entry[13] = sum;
            for (unit, at) in part.iter().zip([1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]) {
                put(&mut entry, at, &unit.to_le_bytes());
            }
            entry
        })
        .collect();
    if let Some(last) = entries.last_mut() {
        last[0] |= 0x40;
    }
    entries.reverse();
    entries
}

fn short_entry(name: &[u8; 11], attributes: u8, first: usize, length: usize) -> [u8; ENTRY] {
    let mut entry = [0; ENTRY];
    put(&mut entry, 0, name);
    entry[11] = attributes;
    for (at, value) in [
        (14, TIME),
        (16, DATE),
        (18, DATE),
        (22, TIME),
        (24, DATE),
        (26, first as u16),
    ] {
        put(&mut entry, at, &value.to_le_bytes());
    }
    put(&mut entry, 28, &(length as u32).to_le_bytes());
    entry
}

/// The entries of a long name, none for a short one, and the short name.
type Name = (Vec<[u8; ENTRY]>, [u8; 11]);

fn names(folder: &[(&str, Node)]) -> Result<Vec<Name>, String> {
    // The short names that are given stay as they are; aliases go around them.
    let mut taken: Vec<[u8; 11]> = folder.iter().filter_map(|item| short_name(item.0).ok()).collect();
    folder
        .iter()
        .map(|&(name, _)| {
            if let Ok(short) = short_name(name) {
                return Ok((Vec::new(), short));
            }
            let units = long_name(name)?;
            let short = alias(name, &taken);
            taken.push(short);
            Ok((long_entries(&units, &short), short))
        })
        .collect()
}

struct Volume {
    /// Everything up to the last cluster in use.
    image: Vec<u8>,
    table: Vec<u16>,
}

impl Volume {
    /// Takes a chain of clusters and answers the first.
    fn take(&mut self, clusters: usize) -> Result<usize, String> {
        if clusters == 0 {
            return Ok(0);
        }
        let first = self.table.len();
        if (first - 2 + clusters) * PER_CLUSTER > SECTORS - (DATA - START) {
            return Err("the files do not fit on the card of 64 MB".into());
        }
        self.table.extend((first + 1..first + clusters).map(|next| next as u16));
        self.table.push(0xffff);
        self.image.resize(DATA * 512 + (self.table.len() - 2) * CLUSTER, 0);
        Ok(first)
    }

    fn at(cluster: usize) -> usize {
        DATA * 512 + (cluster - 2) * CLUSTER
    }

    /// Writes the files of a folder and answers its entries. `own` is its first cluster,
    /// 0 for the root.
    fn folder(&mut self, folder: &[(&str, Node)], own: usize) -> Result<Vec<[u8; ENTRY]>, String> {
        let mut entries = Vec::new();
        for ((name, node), (long, short)) in folder.iter().zip(names(folder)?) {
            entries.extend(long);
            match node {
                Node::File(data) => {
                    let first = self.take(data.len().div_ceil(CLUSTER))?;
                    if first != 0 {
                        put(&mut self.image, Self::at(first), data);
                    }
                    entries.push(short_entry(&short, 0x20, first, data.len()));
                }
                Node::Folder(inner) => {
                    // Its own two entries, `.` and `..`, then those of what is in it.
                    let count = 2 + names(inner)?.iter().map(|name| name.0.len() + 1).sum::<usize>();
                    let first = self.take((count * ENTRY).div_ceil(CLUSTER))?;
                    let mut inside = vec![
                        short_entry(b".          ", 0x10, first, 0),
                        short_entry(b"..         ", 0x10, own, 0),
                    ];
                    inside.extend(self.folder(inner, first).map_err(|error| format!("{name}/: {error}"))?);
                    put(&mut self.image, Self::at(first), inside.as_flattened());
                    entries.push(short_entry(&short, 0x10, first, 0));
                }
            }
        }
        Ok(entries)
    }
}

/// The blocks that are not zero, with their numbers.
pub(super) fn card(files: &[(String, Vec<u8>)]) -> Result<Vec<(u32, [u8; 512])>, String> {
    let mut volume = Volume {
        image: vec![0u8; DATA * 512],
        table: vec![0xfff8, 0xffff],
    };
    let image = &mut volume.image;
    // Partition table: one entry, type 6.
    put(image, 446, &[0, 0xfe, 0xff, 0xff, 6, 0xfe, 0xff, 0xff]);
    put(image, 454, &(START as u32).to_le_bytes());
    put(image, 458, &(SECTORS as u32).to_le_bytes());
    put(image, 510, &[0x55, 0xaa]);
    let boot = START * 512;
    put(image, boot, &[0xeb, 0x3c, 0x90]);
    put(image, boot + 3, b"MSDOS5.0");
    put(image, boot + 11, &512u16.to_le_bytes());
    image[boot + 13] = PER_CLUSTER as u8;
    put(image, boot + 14, &1u16.to_le_bytes());
    image[boot + 16] = 2;
    put(image, boot + 17, &((ROOT_SECTORS * 16) as u16).to_le_bytes());
    image[boot + 21] = 0xf8;
    put(image, boot + 22, &(FAT_SECTORS as u16).to_le_bytes());
    put(image, boot + 24, &63u16.to_le_bytes());
    put(image, boot + 26, &255u16.to_le_bytes());
    put(image, boot + 28, &(START as u32).to_le_bytes());
    put(image, boot + 32, &(SECTORS as u32).to_le_bytes());
    put(image, boot + 36, &[0x80, 0, 0x29, 0x26, 0x20, 0x01, 0x01]);
    put(image, boot + 43, b"SIMPLE     FAT16   ");
    put(image, boot + 510, &[0x55, 0xaa]);

    let entries = volume.folder(&tree(files)?, 0)?;
    if entries.len() > ROOT_SECTORS * 16 {
        return Err("too many files for the card".into());
    }
    let Volume { mut image, table } = volume;
    put(&mut image, ROOT * 512, entries.as_flattened());
    for copy in 0..2 {
        for (index, value) in table.iter().enumerate() {
            let at = (START + 1 + copy * FAT_SECTORS) * 512 + 2 * index;
            put(&mut image, at, &value.to_le_bytes());
        }
    }
    Ok(image
        .chunks(512)
        .enumerate()
        .filter(|(_, block)| block.iter().any(|&byte| byte != 0))
        .map(|(number, block)| (number as u32, block.try_into().unwrap()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn word(bytes: &[u8], at: usize) -> usize {
        u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize
    }

    fn long(bytes: &[u8], at: usize) -> usize {
        word(bytes, at) + (word(bytes, at + 2) << 16)
    }

    /// The volume read back with nothing but the description of the format, for files of
    /// any length around the edges of a cluster.
    #[test]
    fn files_come_back() {
        let files: Vec<(String, Vec<u8>)> = [0, 1, 512, 2048, 2049, 70_000]
            .iter()
            .map(|&length| {
                let data = (0..length).map(|index| (index * 7 + length) as u8).collect();
                (format!("F{length}.BIN"), data)
            })
            .collect();
        let blocks: BTreeMap<_, _> = card(&files).unwrap().into_iter().collect();
        let sector = |number: usize| blocks.get(&(number as u32)).copied().unwrap_or([0; 512]);
        let start = long(&sector(0), 454);
        let boot = sector(start);
        let per_cluster = boot[13] as usize;
        let reserved = word(&boot, 14);
        let fats = boot[16] as usize;
        let root_entries = word(&boot, 17);
        let fat_sectors = word(&boot, 22);
        let root = start + reserved + fats * fat_sectors;
        let data = root + root_entries * 32 / 512;
        let clusters = (long(&boot, 32) - (data - start)) / per_cluster;
        assert!((4085..65525).contains(&clusters), "{clusters} clusters are FAT16");
        assert!((clusters + 2) * 2 <= fat_sectors * 512, "the table holds them");
        for (index, (name, want)) in files.iter().enumerate() {
            let entries = sector(root + index / 16);
            let entry = &entries[index % 16 * 32..][..32];
            let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap().trim().to_string();
            assert_eq!(&format!("{}.{}", text(&entry[..8]), text(&entry[8..11])), name);
            let length = long(entry, 28);
            let (mut cluster, mut got) = (word(entry, 26), Vec::new());
            while got.len() < length {
                assert!((2..0xfff0).contains(&cluster), "the chain of {name} ends early");
                for index in 0..per_cluster {
                    got.extend(sector(data + (cluster - 2) * per_cluster + index));
                }
                cluster = word(&sector(start + reserved + cluster / 256), cluster % 256 * 2);
            }
            assert!(length == 0 || cluster == 0xffff, "the chain of {name} ends");
            got.truncate(length);
            assert_eq!(&got, want, "{name}");
        }
        assert!(short_name("LONGFILENAME.GCODE").is_err());
        assert!(card(&[("A".into(), vec![1]), ("a".into(), vec![2])]).is_err());
    }

    /// A reader of its own, from the description of the format: every file by its full
    /// path, with its content. It checks the chains and both tables on the way.
    fn read_back(blocks: &BTreeMap<u32, [u8; 512]>) -> BTreeMap<String, Vec<u8>> {
        let sector = |number: usize| blocks.get(&(number as u32)).copied().unwrap_or([0; 512]);
        assert_eq!(sector(0)[510..], [0x55, 0xaa]);
        let start = long(&sector(0), 454);
        let boot = sector(start);
        assert_eq!(boot[510..], [0x55, 0xaa]);
        assert_eq!((word(&boot, 11), word(&boot, 19)), (512, 0));
        assert_eq!(long(&boot, 32), long(&sector(0), 458), "the volume fills its partition");
        let per_cluster = boot[13] as usize;
        let table = start + word(&boot, 14);
        let fat_sectors = word(&boot, 22);
        let root = table + boot[16] as usize * fat_sectors;
        let data = root + word(&boot, 17) * 32 / 512;
        for index in 0..fat_sectors {
            assert_eq!(sector(table + index), sector(table + fat_sectors + index), "two tables");
        }
        let mut used = std::collections::BTreeSet::new();
        let mut chain = |mut cluster: usize| {
            let mut got = Vec::new();
            while cluster != 0 && cluster < 0xfff8 {
                assert!(used.insert(cluster), "cluster {cluster} belongs to two files");
                for index in 0..per_cluster {
                    got.extend(sector(data + (cluster - 2) * per_cluster + index));
                }
                cluster = word(&sector(table + cluster / 256), cluster % 256 * 2);
                assert_ne!(cluster, 0, "a chain runs into a free cluster");
            }
            got
        };
        let mut files = BTreeMap::new();
        let top: Vec<u8> = (root..data).flat_map(sector).collect();
        let mut folders = vec![(String::new(), top, 0)];
        while let Some((path, bytes, own)) = folders.pop() {
            let mut units: Vec<u16> = Vec::new();
            let mut sum = None;
            for (number, entry) in bytes.chunks(32).take_while(|entry| entry[0] != 0).enumerate() {
                if entry[11] == 0x0f {
                    let part: Vec<u16> = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
                        .map(|at| word(entry, at) as u16)
                        .into_iter()
                        .take_while(|&unit| unit != 0 && unit != 0xffff)
                        .collect();
                    if entry[0] & 0x40 != 0 {
                        units.clear();
                    }
                    units.splice(0..0, part);
                    sum = Some(entry[13]);
                    continue;
                }
                let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap().trim().to_string();
                let mut name = text(&entry[..8]);
                if entry[8] != b' ' {
                    name = format!("{name}.{}", text(&entry[8..11]));
                }
                if let Some(sum) = sum.take() {
                    let own = entry[..11]
                        .iter()
                        .fold(0u32, |sum, &byte| (((sum & 1) << 7) + (sum >> 1) + byte as u32) & 255);
                    assert_eq!(own, sum as u32, "checksum of the short name {name}");
                    name = String::from_utf16(&units).unwrap();
                }
                let cluster = word(entry, 26);
                if name == "." || name == ".." {
                    assert!(number < 2);
                    if name == "." {
                        assert_eq!(cluster, own);
                    }
                    continue;
                }
                let full = format!("{path}{name}");
                if entry[11] & 0x10 != 0 {
                    folders.push((format!("{full}/"), chain(cluster), cluster));
                } else {
                    let length = long(entry, 28);
                    let mut content = chain(cluster);
                    assert_eq!(content.len(), length.div_ceil(per_cluster * 512) * per_cluster * 512);
                    content.truncate(length);
                    assert!(files.insert(full, content).is_none());
                }
            }
        }
        files
    }

    #[test]
    fn long_names_and_folders_come_back() {
        let files: Vec<(String, Vec<u8>)> = [
            "wokwi-project.txt",
            "wokwi-project.old.txt",
            "diagram.json",
            "a b.c",
            "DIAGRA~1.JSO",
            "data/config.txt",
            "data/deeper/A name that needs three entries, not two.dat",
            "data/EMPTY",
        ]
        .iter()
        .enumerate()
        .map(|(index, name)| (name.to_string(), vec![index as u8; index * 900]))
        .collect();
        let blocks = card(&files).unwrap();
        assert!(
            blocks.len() < 100,
            "only what is written takes memory: {}",
            blocks.len()
        );
        let got = read_back(&blocks.into_iter().collect());
        // A short name is stored in capitals, whatever it was called.
        let want: BTreeMap<_, _> = files
            .into_iter()
            .map(|(path, data)| {
                let path: Vec<_> = path
                    .split('/')
                    .map(|name| match short_name(name) {
                        Ok(_) => name.to_ascii_uppercase(),
                        Err(_) => name.to_owned(),
                    })
                    .collect();
                (path.join("/"), data)
            })
            .collect();
        assert_eq!(got, want);
        // A folder of many names needs more than one cluster.
        let many: Vec<_> = (0..100).map(|i| (format!("d/file number {i}.txt"), vec![1])).collect();
        assert_eq!(read_back(&card(&many).unwrap().into_iter().collect()).len(), 100);
        for wrong in [
            &["a/b", "a"][..],
            &["a", "a/b"],
            &["a*b"],
            &["x/"],
            &["a/../b"],
            &["f", "F"],
        ] {
            let files: Vec<_> = wrong.iter().map(|name| (name.to_string(), vec![])).collect();
            assert!(card(&files).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn an_empty_card_is_small_and_always_the_same() {
        let blocks = card(&[]).unwrap();
        // Partition table, boot sector, and the first sector of each table.
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks, card(&[]).unwrap());
        assert!(read_back(&blocks.into_iter().collect()).is_empty());
    }
}
