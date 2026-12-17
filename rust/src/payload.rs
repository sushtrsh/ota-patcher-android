use crate::bspatch::apply_bspatch;
use crate::proto::{DeltaArchiveManifest, Extent, OperationType, PartitionUpdate};
use anyhow::{bail, Context, Result};
use bzip2::read::BzDecoder;
use prost::Message;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use zip::ZipArchive;

pub struct PayloadSource {
    pub path: PathBuf,
    pub metadata_text: Option<String>,
    pub manifest: DeltaArchiveManifest,
    pub data_offset: u64,
}

impl PayloadSource {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("Failed to open input: {}", path.display()))?;

        let mut magic = [0u8; 4];
        file.read_exact(&mut magic)?;
        file.seek(SeekFrom::Start(0))?;

        let (payload_offset, metadata_text) = if &magic[0..2] == b"PK" {
            let mut archive = ZipArchive::new(file)
                .with_context(|| format!("Failed to open zip archive: {}", path.display()))?;

            let metadata_text = archive
                .by_name("META-INF/com/android/metadata")
                .ok()
                .and_then(|mut f| {
                    let mut s = String::new();
                    f.read_to_string(&mut s).ok().map(|_| s)
                });

            let payload_entry = archive
                .by_name("payload.bin")
                .context("payload.bin not found inside zip")?;

            if payload_entry.compression() != zip::CompressionMethod::Stored {
                bail!(
                    "payload.bin inside zip is compressed ({:?}); please unzip payload.bin first",
                    payload_entry.compression()
                );
            }
            (payload_entry.data_start(), metadata_text)
        } else if &magic == b"CrAU" {
            (0u64, None)
        } else {
            bail!("Unrecognized file format (expected .zip or CrAU payload.bin)");
        };

        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(payload_offset))?;

        let mut hdr_magic = [0u8; 4];
        f.read_exact(&mut hdr_magic)?;
        if &hdr_magic != b"CrAU" {
            bail!("Invalid payload magic: {:?}", hdr_magic);
        }

        let mut u64_buf = [0u8; 8];
        f.read_exact(&mut u64_buf)?;
        let version = u64::from_be_bytes(u64_buf);
        if version != 2 {
            bail!("Unsupported payload format version: {version}");
        }

        f.read_exact(&mut u64_buf)?;
        let manifest_size = u64::from_be_bytes(u64_buf) as usize;

        let mut u32_buf = [0u8; 4];
        f.read_exact(&mut u32_buf)?;
        let metadata_sig_size = u32::from_be_bytes(u32_buf) as u64;

        let mut manifest_bytes = vec![0u8; manifest_size];
        f.read_exact(&mut manifest_bytes)?;

        let manifest = DeltaArchiveManifest::decode(&manifest_bytes[..])
            .context("Failed to decode DeltaArchiveManifest protobuf")?;

        let data_offset = payload_offset + 24 + manifest_size as u64 + metadata_sig_size;

        Ok(Self {
            path: path.to_path_buf(),
            metadata_text,
            manifest,
            data_offset,
        })
    }

    pub fn block_size(&self) -> u64 {
        self.manifest.block_size.unwrap_or(4096) as u64
    }

    pub fn inspect_string(&self) -> String {
        let mut out = String::new();
        if let Some(meta) = &self.metadata_text {
            let _ = writeln!(out, "=== OTA Metadata ===");
            for line in meta.lines() {
                if !line.starts_with("ota-property-files=")
                    && !line.starts_with("ota-streaming-property-files=")
                {
                    let _ = writeln!(out, "  {line}");
                }
            }
            let _ = writeln!(out);
        }

        let _ = writeln!(out, "=== Payload Manifest ===");
        let _ = writeln!(out, "  Block size    : {} bytes", self.block_size());
        let _ = writeln!(
            out,
            "  Minor version : {}",
            self.manifest.minor_version.unwrap_or(0)
        );
        let _ = writeln!(
            out,
            "  Partitions    : {}",
            self.manifest.partitions.len()
        );

        let _ = writeln!(out, "\n=== Partitions ===");
        for p in &self.manifest.partitions {
            let old_sz = p.old_partition_info.as_ref().and_then(|i| i.size).unwrap_or(0);
            let new_sz = p.new_partition_info.as_ref().and_then(|i| i.size).unwrap_or(0);
            let _ = writeln!(
                out,
                "  {:<16} old={} new={} ops={}",
                p.partition_name,
                old_sz,
                new_sz,
                p.operations.len()
            );
        }
        out
    }

    pub fn patch_all<F>(
        &self,
        old_dir: Option<&Path>,
        out_dir: &Path,
        filter: Option<&HashSet<String>>,
        skip_verify: bool,
        jobs: usize,
        on_progress: F,
    ) -> Result<String>
    where
        F: Fn(&str, usize, usize) + Sync + Send,
    {
        fs::create_dir_all(out_dir)
            .with_context(|| format!("Failed to create output dir: {}", out_dir.display()))?;

        let selected: Vec<&PartitionUpdate> = self
            .manifest
            .partitions
            .iter()
            .filter(|p| match filter {
                Some(set) => set.contains(&p.partition_name),
                None => true,
            })
            .collect();

        if selected.is_empty() {
            bail!("No matching partitions found to process");
        }

        let total = selected.len();
        let done = AtomicUsize::new(0);

        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(jobs.max(1))
            .build()?;

        pool.install(|| {
            selected.par_iter().try_for_each(|part| -> Result<()> {
                let cur = done.load(Ordering::Relaxed);
                on_progress(&format!("Patching {}...", part.partition_name), cur, total);
                self.patch_partition(part, old_dir, out_dir, skip_verify)?;
                let now_done = done.fetch_add(1, Ordering::Relaxed) + 1;
                on_progress(&format!("Finished {}", part.partition_name), now_done, total);
                Ok(())
            })
        })?;

        Ok(format!(
            "Successfully patched {total} partition(s) to {}",
            out_dir.display()
        ))
    }

    fn patch_partition(
        &self,
        part: &PartitionUpdate,
        old_dir: Option<&Path>,
        out_dir: &Path,
        skip_verify: bool,
    ) -> Result<()> {
        let block_size = self.block_size();
        let needs_old = part.operations.iter().any(|op| {
            matches!(
                OperationType::try_from(op.r#type),
                Ok(OperationType::SourceCopy
                    | OperationType::SourceBsdiff
                    | OperationType::BrotliBsdiff
                    | OperationType::Bsdiff)
            )
        });

        let mut old_file = if needs_old {
            let dir = old_dir.with_context(|| {
                format!(
                    "Partition '{}' is incremental and requires old stock dir with {}.img",
                    part.partition_name, part.partition_name
                )
            })?;
            let old_path = dir.join(format!("{}.img", part.partition_name));
            let mut f = File::open(&old_path).with_context(|| {
                format!(
                    "Missing source image for '{}': {}",
                    part.partition_name,
                    old_path.display()
                )
            })?;

            if !skip_verify {
                if let Some(old_info) = &part.old_partition_info {
                    if let Some(expected_hash) = &old_info.hash {
                        let actual = sha256_file(&mut f, old_info.size)?;
                        if &actual != expected_hash {
                            let actual_size = f.metadata()?.len();
                            let expected_size = old_info.size.unwrap_or(0);
                            let mtk_hint = detect_mtk_wrapper(&mut f)?;
                            bail!(
                                "Old image SHA-256 mismatch for {}: expected {} ({} bytes), got {} (file {} bytes). {}",
                                part.partition_name,
                                hex::encode(expected_hash),
                                expected_size,
                                hex::encode(actual),
                                actual_size,
                                mtk_hint.unwrap_or_else(|| "Use the exact pre-build raw partition image; do not skip verification.".to_string())
                            );
                        }
                    }
                }
            }
            Some(f)
        } else {
            None
        };

        let out_path = out_dir.join(format!("{}.img", part.partition_name));
        let mut out_file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .truncate(true)
            .open(&out_path)
            .with_context(|| format!("Failed to create {}", out_path.display()))?;

        let mut payload_file = File::open(&self.path)?;

        for op in &part.operations {
            let op_type = OperationType::try_from(op.r#type)
                .with_context(|| format!("Unknown operation type: {}", op.r#type))?;

            let data = if let (Some(off), Some(len)) = (op.data_offset, op.data_length) {
                if len > 0 {
                    let mut buf = vec![0u8; len as usize];
                    payload_file.seek(SeekFrom::Start(self.data_offset + off))?;
                    payload_file.read_exact(&mut buf)?;
                    if !skip_verify {
                        if let Some(expected) = &op.data_sha256_hash {
                            let actual = Sha256::digest(&buf);
                            if actual.as_slice() != expected.as_slice() {
                                bail!(
                                    "Operation data SHA-256 mismatch in {}",
                                    part.partition_name
                                );
                            }
                        }
                    }
                    buf
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            match op_type {
                OperationType::Replace => {
                    write_extents(&mut out_file, &op.dst_extents, &data, block_size)?;
                }
                OperationType::ReplaceBz => {
                    let mut dec = BzDecoder::new(&data[..]);
                    let mut out = Vec::new();
                    dec.read_to_end(&mut out)?;
                    write_extents(&mut out_file, &op.dst_extents, &out, block_size)?;
                }
                OperationType::ReplaceXz => {
                    let mut out = Vec::new();
                    let mut cursor = std::io::Cursor::new(&data);
                    lzma_rs::xz_decompress(&mut cursor, &mut out)
                        .context("XZ decompression failed")?;
                    write_extents(&mut out_file, &op.dst_extents, &out, block_size)?;
                }
                OperationType::Zstd => {
                    let mut dec = ruzstd::StreamingDecoder::new(&data[..])
                        .context("Zstd decoder init failed")?;
                    let mut out = Vec::new();
                    dec.read_to_end(&mut out)?;
                    write_extents(&mut out_file, &op.dst_extents, &out, block_size)?;
                }
                OperationType::Zero | OperationType::Discard => {
                    let total: u64 = op
                        .dst_extents
                        .iter()
                        .map(|e| e.num_blocks.unwrap_or(0) * block_size)
                        .sum();
                    let zeros = vec![0u8; total as usize];
                    write_extents(&mut out_file, &op.dst_extents, &zeros, block_size)?;
                }
                OperationType::SourceCopy => {
                    let src_f = old_file.as_mut().context("SOURCE_COPY requires old image")?;
                    let src_bytes = read_extents(src_f, &op.src_extents, block_size)?;
                    write_extents(&mut out_file, &op.dst_extents, &src_bytes, block_size)?;
                }
                OperationType::BrotliBsdiff | OperationType::SourceBsdiff | OperationType::Bsdiff => {
                    let src_f = old_file.as_mut().context("BSDIFF requires old image")?;
                    let mut src_bytes = read_extents(src_f, &op.src_extents, block_size)?;
                    if let Some(src_len) = op.src_length {
                        src_bytes.truncate(src_len as usize);
                    }
                    let patched = apply_bspatch(&src_bytes, &data).with_context(|| {
                        format!("bspatch failed on partition {}", part.partition_name)
                    })?;
                    write_extents(&mut out_file, &op.dst_extents, &patched, block_size)?;
                }
                other => {
                    bail!(
                        "Unsupported operation {:?} in partition {}",
                        other,
                        part.partition_name
                    );
                }
            }
        }

        out_file.flush()?;
        write_verity_hash_tree(&mut out_file, part, block_size)?;

        if let Some(new_info) = &part.new_partition_info {
            if let Some(new_sz) = new_info.size {
                out_file.set_len(new_sz)?;
            }
            if !skip_verify {
                if let Some(expected_hash) = &new_info.hash {
                    out_file.flush()?;
                    let actual = sha256_file(&mut out_file, new_info.size)?;
                    if &actual != expected_hash {
                        bail!(
                            "Output SHA-256 mismatch for {}: expected {}, got {}",
                            part.partition_name,
                            hex::encode(expected_hash),
                            hex::encode(actual)
                        );
                    }
                }
            }
        }

        Ok(())
    }
}

fn detect_mtk_wrapper(file: &mut File) -> Result<Option<String>> {
    let mut header = [0u8; 512];
    file.seek(SeekFrom::Start(0))?;
    if file.read_exact(&mut header).is_err() {
        file.seek(SeekFrom::Start(0))?;
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    let magic = u32::from_le_bytes(header[0..4].try_into().expect("4-byte slice"));
    let ext_magic = u32::from_le_bytes(header[48..52].try_into().expect("4-byte slice"));
    if magic != 0x5888_1688 || ext_magic != 0x5889_1689 {
        return Ok(None);
    }
    let size_low = u32::from_le_bytes(header[4..8].try_into().expect("4-byte slice")) as u64;
    let size_high = u32::from_le_bytes(header[68..72].try_into().expect("4-byte slice")) as u64;
    let declared_size = size_low | (size_high << 32);
    let name_end = header[8..40].iter().position(|b| *b == 0).unwrap_or(32);
    let name = String::from_utf8_lossy(&header[8..8 + name_end]);
    Ok(Some(format!(
        "Detected MTK wrapper '{}' (declared payload {} bytes, 512-byte header). OTA hash covers the exact raw pre-build partition, so only use a stripped image if its SHA-256 matches.",
        name, declared_size
    )))
}

fn read_extents(file: &mut File, extents: &[Extent], block_size: u64) -> Result<Vec<u8>> {
    let total_bytes: u64 = extents
        .iter()
        .map(|e| e.num_blocks.unwrap_or(0) * block_size)
        .sum();
    let mut buf = vec![0u8; total_bytes as usize];
    let mut pos = 0usize;
    for ext in extents {
        let start = ext.start_block.unwrap_or(0) * block_size;
        let len = (ext.num_blocks.unwrap_or(0) * block_size) as usize;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf[pos..pos + len])?;
        pos += len;
    }
    Ok(buf)
}

fn write_extents(file: &mut File, extents: &[Extent], data: &[u8], block_size: u64) -> Result<()> {
    let mut pos = 0usize;
    for ext in extents {
        let start = ext.start_block.unwrap_or(0) * block_size;
        let len = (ext.num_blocks.unwrap_or(0) * block_size) as usize;
        file.seek(SeekFrom::Start(start))?;
        let end = (pos + len).min(data.len());
        if pos < end {
            file.write_all(&data[pos..end])?;
        }
        let written = end.saturating_sub(pos);
        if written < len {
            let pad = vec![0u8; len - written];
            file.write_all(&pad)?;
        }
        pos += len;
    }
    Ok(())
}

fn sha256_file(file: &mut File, max_bytes: Option<u64>) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut remaining = max_bytes.unwrap_or(u64::MAX);
    while remaining > 0 {
        let to_read = (buf.len() as u64).min(remaining) as usize;
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(hasher.finalize().to_vec())
}

fn write_verity_hash_tree(
    out_file: &mut File,
    part: &PartitionUpdate,
    block_size: u64,
) -> Result<()> {
    let (Some(data_ext), Some(tree_ext)) = (&part.hash_tree_data_extent, &part.hash_tree_extent)
    else {
        return Ok(());
    };
    let tree_blocks = tree_ext.num_blocks.unwrap_or(0);
    let data_blocks = data_ext.num_blocks.unwrap_or(0);
    if tree_blocks == 0 || data_blocks == 0 {
        return Ok(());
    }

    let alg = part
        .hash_tree_algorithm
        .as_deref()
        .unwrap_or("sha256")
        .to_ascii_lowercase();
    if alg != "sha256" {
        bail!(
            "Unsupported hash_tree_algorithm '{}' in {}",
            alg,
            part.partition_name
        );
    }

    let salt = part.hash_tree_salt.as_deref().unwrap_or(&[]);
    let bs = block_size as usize;

    let mut levels: Vec<Vec<u8>> = Vec::new();
    let data_start = data_ext.start_block.unwrap_or(0) * block_size;
    out_file.seek(SeekFrom::Start(data_start))?;

    let mut block_buf = vec![0u8; bs];
    let mut level0 = Vec::with_capacity((data_blocks as usize) * 32);
    for _ in 0..data_blocks {
        out_file.read_exact(&mut block_buf)?;
        let mut h = Sha256::new();
        h.update(salt);
        h.update(&block_buf);
        level0.extend_from_slice(&h.finalize());
    }
    let rem = level0.len() % bs;
    if rem != 0 {
        level0.resize(level0.len() + (bs - rem), 0);
    }
    levels.push(level0);

    loop {
        let prev = levels.last().unwrap();
        let prev_blocks = prev.len() / bs;
        if prev_blocks <= 1 {
            break;
        }
        let mut next_level = Vec::with_capacity(prev_blocks * 32);
        for chunk in prev.chunks_exact(bs) {
            let mut h = Sha256::new();
            h.update(salt);
            h.update(chunk);
            next_level.extend_from_slice(&h.finalize());
        }
        let rem = next_level.len() % bs;
        if rem != 0 {
            next_level.resize(next_level.len() + (bs - rem), 0);
        }
        levels.push(next_level);
    }

    let tree_start = tree_ext.start_block.unwrap_or(0) * block_size;
    out_file.seek(SeekFrom::Start(tree_start))?;
    let mut total_written = 0u64;
    for level in levels.iter().rev() {
        out_file.write_all(level)?;
        total_written += level.len() as u64;
    }

    let expected_bytes = tree_blocks * block_size;
    if total_written != expected_bytes {
        bail!(
            "Hash tree size mismatch for {}: computed {} bytes, expected {} bytes",
            part.partition_name,
            total_written,
            expected_bytes
        );
    }

    Ok(())
}
