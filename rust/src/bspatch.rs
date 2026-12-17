use anyhow::{bail, Context, Result};
use bzip2::read::BzDecoder;
use std::io::Read;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compression {
    None,
    Bzip2,
    Brotli,
}

impl Compression {
    fn from_byte(b: u8) -> Result<Self> {
        match b {
            0 => Ok(Self::None),
            1 => Ok(Self::Bzip2),
            2 => Ok(Self::Brotli),
            other => bail!("Unsupported BSDF2 compression type: {other}"),
        }
    }
}

fn offtin(buf: &[u8]) -> i64 {
    let mut y = (buf[7] & 0x7f) as i64;
    for &b in buf[..7].iter().rev() {
        y = y * 256 + b as i64;
    }
    if buf[7] & 0x80 != 0 {
        -y
    } else {
        y
    }
}

fn decompress_stream<'a>(data: &'a [u8], comp: Compression) -> Result<Box<dyn Read + 'a>> {
    match comp {
        Compression::None => Ok(Box::new(std::io::Cursor::new(data))),
        Compression::Bzip2 => Ok(Box::new(BzDecoder::new(data))),
        Compression::Brotli => Ok(Box::new(brotli::Decompressor::new(data, 4096))),
    }
}

pub fn apply_bspatch(old: &[u8], patch: &[u8]) -> Result<Vec<u8>> {
    if patch.len() < 32 {
        bail!("Patch too short ({} bytes < 32)", patch.len());
    }

    let (ctrl_comp, diff_comp, extra_comp) = if &patch[0..8] == b"BSDIFF40" {
        (Compression::Bzip2, Compression::Bzip2, Compression::Bzip2)
    } else if &patch[0..5] == b"BSDF2" {
        (
            Compression::from_byte(patch[5])?,
            Compression::from_byte(patch[6])?,
            Compression::from_byte(patch[7])?,
        )
    } else {
        bail!("Invalid bspatch magic: {:?}", &patch[0..8]);
    };

    let ctrl_len = offtin(&patch[8..16]);
    let diff_len = offtin(&patch[16..24]);
    let new_size = offtin(&patch[24..32]);

    if ctrl_len < 0 || diff_len < 0 || new_size < 0 {
        bail!("Negative length in bspatch header");
    }

    let ctrl_len = ctrl_len as usize;
    let diff_len = diff_len as usize;
    let new_size = new_size as usize;

    let ctrl_start = 32usize;
    let diff_start = ctrl_start.checked_add(ctrl_len).context("ctrl_len overflow")?;
    let extra_start = diff_start.checked_add(diff_len).context("diff_len overflow")?;

    if extra_start > patch.len() {
        bail!("Patch truncated");
    }

    let mut ctrl_reader = decompress_stream(&patch[ctrl_start..diff_start], ctrl_comp)?;
    let mut diff_reader = decompress_stream(&patch[diff_start..extra_start], diff_comp)?;
    let mut extra_reader = decompress_stream(&patch[extra_start..], extra_comp)?;

    let mut out = vec![0u8; new_size];
    let mut old_pos: isize = 0;
    let mut new_pos: usize = 0;
    let mut ctrl_buf = [0u8; 24];

    while new_pos < new_size {
        ctrl_reader.read_exact(&mut ctrl_buf)?;
        let add_len = offtin(&ctrl_buf[0..8]) as usize;
        let copy_len = offtin(&ctrl_buf[8..16]) as usize;
        let seek_off = offtin(&ctrl_buf[16..24]);

        if new_pos + add_len > new_size {
            bail!("Corrupt bspatch: add_len exceeds new_size");
        }
        diff_reader.read_exact(&mut out[new_pos..new_pos + add_len])?;

        for i in 0..add_len {
            let idx = old_pos + i as isize;
            if idx >= 0 && (idx as usize) < old.len() {
                out[new_pos + i] = out[new_pos + i].wrapping_add(old[idx as usize]);
            }
        }

        new_pos += add_len;
        old_pos += add_len as isize;

        if new_pos + copy_len > new_size {
            bail!("Corrupt bspatch: copy_len exceeds new_size");
        }
        extra_reader.read_exact(&mut out[new_pos..new_pos + copy_len])?;

        new_pos += copy_len;
        old_pos += seek_off as isize;
    }

    Ok(out)
}
