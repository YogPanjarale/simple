//! A fresh memory card with files on it: one FAT16 partition, as a camera or a PC would
//! format a small card. Only for filling a card before it is used.
//! Layout: Microsoft FAT specification, version 1.03.

const START: usize = 2048;
/// 64 MB.
const SECTORS: usize = 131_072;
const PER_CLUSTER: usize = 4;
const FAT_SECTORS: usize = 128;
const ROOT_SECTORS: usize = 32;
const ROOT: usize = START + 1 + 2 * FAT_SECTORS;
const DATA: usize = ROOT + ROOT_SECTORS;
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
    if stem.is_empty() || stem.len() > 8 || extension.len() > 3 || !allowed(stem) || !allowed(extension) {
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

/// The blocks that are not zero, with their numbers.
pub(super) fn card(files: &[(String, Vec<u8>)]) -> Result<Vec<(u32, [u8; 512])>, String> {
    if files.len() > ROOT_SECTORS * 16 {
        return Err("too many files for the card".into());
    }
    let mut image = vec![0u8; DATA * 512];
    // Partition table: one entry, type 6.
    put(&mut image, 446, &[0, 0xfe, 0xff, 0xff, 6, 0xfe, 0xff, 0xff]);
    put(&mut image, 454, &(START as u32).to_le_bytes());
    put(&mut image, 458, &(SECTORS as u32).to_le_bytes());
    put(&mut image, 510, &[0x55, 0xaa]);
    let boot = START * 512;
    put(&mut image, boot, &[0xeb, 0x3c, 0x90]);
    put(&mut image, boot + 3, b"MSDOS5.0");
    put(&mut image, boot + 11, &512u16.to_le_bytes());
    image[boot + 13] = PER_CLUSTER as u8;
    put(&mut image, boot + 14, &1u16.to_le_bytes());
    image[boot + 16] = 2;
    put(&mut image, boot + 17, &((ROOT_SECTORS * 16) as u16).to_le_bytes());
    image[boot + 21] = 0xf8;
    put(&mut image, boot + 22, &(FAT_SECTORS as u16).to_le_bytes());
    put(&mut image, boot + 24, &63u16.to_le_bytes());
    put(&mut image, boot + 26, &255u16.to_le_bytes());
    put(&mut image, boot + 28, &(START as u32).to_le_bytes());
    put(&mut image, boot + 32, &(SECTORS as u32).to_le_bytes());
    put(&mut image, boot + 36, &[0x80, 0, 0x29, 0x26, 0x20, 0x01, 0x01]);
    put(&mut image, boot + 43, b"SIMPLE     FAT16   ");
    put(&mut image, boot + 510, &[0x55, 0xaa]);

    let mut table = vec![0xfff8u16, 0xffff];
    for (index, (name, data)) in files.iter().enumerate() {
        let entry_name = short_name(name)?;
        if files[..index].iter().any(|file| file.0.eq_ignore_ascii_case(name)) {
            return Err(format!("{name:?} is on the card twice"));
        }
        let first = if data.is_empty() { 0 } else { table.len() };
        let clusters = data.len().div_ceil(512 * PER_CLUSTER);
        if (table.len() + clusters) * PER_CLUSTER > SECTORS - (DATA - START) {
            return Err("the files do not fit on the card of 64 MB".into());
        }
        for cluster in 1..=clusters {
            table.push(if cluster == clusters {
                0xffff
            } else {
                (first + cluster) as u16
            });
        }
        image.extend_from_slice(data);
        image.resize(DATA * 512 + (table.len() - 2) * PER_CLUSTER * 512, 0);
        let entry = ROOT * 512 + index * 32;
        put(&mut image, entry, &entry_name);
        image[entry + 11] = 0x20;
        for (at, value) in [
            (14, TIME),
            (16, DATE),
            (18, DATE),
            (22, TIME),
            (24, DATE),
            (26, first as u16),
        ] {
            put(&mut image, entry + at, &value.to_le_bytes());
        }
        put(&mut image, entry + 28, &(data.len() as u32).to_le_bytes());
    }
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
}
