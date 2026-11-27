//! The backup set as bytes: a minimal ustar tar of `snapshot/manifest.json`, `snapshot/chorus.db`
//! and every blob the snapshot's manifest lists (from the shared `blobs/` pool beside it). This is
//! the ordinary local snapshot, unchanged (D-425): the writer checks each file's digest against the
//! snapshot's own manifest as it packs it, and the owner's restore hands the unpacked `snapshot/` to
//! the ordinary `backup::restore`, which does all the verification.
//!
//! A tar rather than a custom container so a restore is possible without this program: `age -d`
//! and `tar -xf` on any machine the owner has. Only what we write is read back (regular files,
//! names under 100 or split into the prefix field, any size: octal below 8 GiB and GNU base-256
//! from 8 GiB, which GNU tar, bsdtar and Python's tarfile read), and a path that would escape the
//! destination is refused.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use sha2::{Digest, Sha256};

const BLOCK: usize = 512;

/// A finished local snapshot and the blob pool beside it, as the backup set.
pub struct Set {
    snapshot: crate::backup::Snapshot,
}

impl Set {
    pub fn open(snapshot: &Path) -> anyhow::Result<Set> {
        let mut snapshot = crate::backup::Snapshot::open(snapshot)?;
        // L1: the manifest must name exactly the blobs the database marks complete. A manifest that
        // lost an entry but is still valid JSON (an operator edit, or corruption) would otherwise get
        // a receipt and count as a success, and only the owner's monthly check would refuse it.
        snapshot.check_inventory()?;
        Ok(Set { snapshot })
    }

    /// The snapshot's own id: the random suffix of `chorus-YYYYMMDD-HHMMSS-xxxxxxxx`.
    pub fn backup_id(&self) -> String {
        let name = self.snapshot.directory().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        name.rsplit('-').next().unwrap_or_default().to_string()
    }

    /// The snapshot itself: the one place that says what a member is (D-443 (a), H4).
    pub(crate) fn snapshot(&self) -> &crate::backup::Snapshot {
        &self.snapshot
    }

    /// Every file in the set, as (tar name, path on disk, expected size and SHA-256), in a fixed
    /// order, **one at a time**: the caller gets an iterator that builds and checks one path per
    /// step, so a 100,000-blob set costs one entry here, not a `Vec` of 100,000 names and paths.
    pub fn entries(&self) -> impl Iterator<Item = anyhow::Result<(String, PathBuf, u64, String)>> + '_ {
        self.snapshot
            .members()
            .map(|member| member.map(|member| (member.name, member.path, member.size, member.sha256)))
    }
}

/// Write the set as a tar stream; returns the number of bytes written. Walks the set with
/// [`Set::entries`], so one blob is opened and copied at a time, and hashes each file as it copies
/// it: a same-size change to the database or a blob after the snapshot was made fails the upload
/// (which is then aborted), so corrupt content never becomes a recorded backup.
pub fn write_tar(set: &Set, out: &mut dyn Write) -> anyhow::Result<u64> {
    struct HashingWriter<'a> {
        inner: &'a mut dyn Write,
        hasher: Sha256,
    }
    impl Write for HashingWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.hasher.update(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    let mut written = 0u64;
    for member in set.snapshot().members() {
        let member = member?;
        let crate::backup::Member { name, path, size, sha256, kind } = member;
        let is_manifest = kind == crate::backup::MemberKind::Manifest;
        if is_manifest {
            ensure!(
                size <= crate::backup::MAX_INNER_MANIFEST_BYTES && size == set.snapshot().manifest_bytes(),
                "the snapshot manifest changed before it was packed"
            );
        }
        written += header(out, &name, size)?;
        let mut file = File::open(&path).map_err(|_| anyhow::anyhow!("reading a snapshot file failed"))?;
        let mut hashed = HashingWriter { inner: out, hasher: Sha256::new() };
        let copied = std::io::copy(&mut file, &mut hashed)?;
        let digest = format!("{:x}", hashed.hasher.finalize());
        if is_manifest {
            ensure!(
                copied == set.snapshot().manifest_bytes() && digest == sha256,
                "the snapshot manifest changed while it was being backed up"
            );
        } else {
            ensure!(copied == size, "a snapshot file changed size while it was being backed up");
            ensure!(digest == sha256, "a snapshot file does not match its manifest's digest");
        }
        written += copied;
        written += pad(out, copied)?;
    }
    // two zero blocks end the archive
    out.write_all(&[0u8; BLOCK * 2])?;
    written += (BLOCK * 2) as u64;
    Ok(written)
}

/// One ustar header, then the file's data follows. `name` must be a relative path.
fn header(out: &mut dyn Write, name: &str, size: u64) -> anyhow::Result<u64> {
    ensure!(!name.is_empty() && !name.starts_with('/'), "a tar name must be relative: {name}");
    ensure!(!name.contains('\\') && !name.contains(':'), "a tar name has a Windows separator or drive: {name}");
    ensure!(!name.split('/').any(|part| part == ".."), "a tar name must not climb: {name}");
    let mut block = [0u8; BLOCK];
    let (prefix, leaf) = split_name(name);
    put(&mut block[0..100], leaf.as_bytes());
    // Owner-only (Astra R2-6): `tar -xf` by hand applies the member's mode, and these are the
    // plaintext database and attachments. The archive has no directory members: the directories
    // a manual extraction makes follow the umask OPS §5 sets first (077).
    put(&mut block[100..108], b"0000600\0");
    put(&mut block[108..116], b"0000000\0");
    put(&mut block[116..124], b"0000000\0");
    put(&mut block[124..136], &size_field(size));
    put(&mut block[136..148], b"00000000000\0");
    block[156] = b'0'; // a regular file
    put(&mut block[257..263], b"ustar\0");
    put(&mut block[263..265], b"00");
    put(&mut block[345..345 + prefix.len()], prefix.as_bytes());
    // the checksum is computed with its own field filled with spaces
    for byte in &mut block[148..156] {
        *byte = b' ';
    }
    let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
    put(&mut block[148..156], format!("{sum:06o}\0 ").as_bytes());
    out.write_all(&block)?;
    Ok(BLOCK as u64)
}

/// ustar's octal size field holds 11 digits, so a member of 8 GiB or more (a large database) is
/// written in GNU base-256: the high bit of the first byte set, the size big-endian in the rest
/// (Astra R2-10). Every size below that stays plain octal, as before.
const OCTAL_LIMIT: u64 = 8 * 1024 * 1024 * 1024;

fn size_field(size: u64) -> [u8; 12] {
    let mut field = [0u8; 12];
    if size < OCTAL_LIMIT {
        field[..12].copy_from_slice(format!("{size:011o}\0").as_bytes());
    } else {
        field[0] = 0x80;
        field[4..].copy_from_slice(&size.to_be_bytes());
    }
    field
}

/// A member's size, from either encoding [`size_field`] writes. A negative base-256 value (first
/// byte 0xff) or one past `u64` is refused.
fn entry_size(field: &[u8]) -> Option<u64> {
    if field[0] & 0x80 == 0 {
        return octal(field);
    }
    if field[0] != 0x80 || field[1..4].iter().any(|b| *b != 0) {
        return None;
    }
    Some(u64::from_be_bytes(field[4..12].try_into().ok()?))
}

/// The most bytes the encrypted set can take, from the manifest's sizes and the database's: every
/// member's header and padding, the end blocks, and age's 16 bytes per 64 KiB chunk plus its
/// header. An upper bound, so an upload that cannot fit one object fails before it starts.
pub(crate) fn ciphertext_bound(set: &Set) -> anyhow::Result<u64> {
    let snapshot = set.snapshot();
    let members = (crate::backup::fixed_members() + snapshot.blob_count()) as u64;
    let tar = snapshot
        .content_bytes()?
        .checked_add(snapshot.manifest_bytes())
        .and_then(|n| n.checked_add(members.checked_mul(2 * BLOCK as u64)?))
        .and_then(|n| n.checked_add(2 * BLOCK as u64))
        .context("the snapshot's size total is too large")?;
    tar.checked_add(tar.div_ceil(64 * 1024) * 16 + 1024).context("the snapshot's size total is too large")
}

fn put(field: &mut [u8], value: &[u8]) {
    let n = value.len().min(field.len());
    field[..n].copy_from_slice(&value[..n]);
}

fn pad(out: &mut dyn Write, written: u64) -> anyhow::Result<u64> {
    let remainder = (written % BLOCK as u64) as usize;
    if remainder == 0 {
        return Ok(0);
    }
    let filler = vec![0u8; BLOCK - remainder];
    out.write_all(&filler)?;
    Ok(filler.len() as u64)
}

/// ustar's 255-byte name: a 100-byte leaf and a 155-byte prefix.
fn split_name(name: &str) -> (String, String) {
    if name.len() <= 100 {
        return (String::new(), name.to_string());
    }
    // split at a '/' so the leaf fits; the prefix then holds the rest
    let mut split = None;
    for (index, byte) in name.bytes().enumerate() {
        if byte == b'/' && index <= 155 && name.len() - index - 1 <= 100 {
            split = Some(index);
        }
    }
    match split {
        Some(index) => (name[..index].to_string(), name[index + 1..].to_string()),
        None => (String::new(), name.to_string()),
    }
}

/// The only entry names a format-1 set contains: the snapshot's two files and one blob per sharded
/// path. The set itself answers this (`backup::is_member_name`, D-443 (a)): checked as a whole
/// string before any path is built, so a member can never name a path outside the destination
/// (Windows `..\x`, `C:\x`, `\\server\share`, or a slash path with `..`).
pub fn allowed_name(name: &str) -> bool {
    crate::backup::is_member_name(name)
}

/// Unpack a tar stream into `into`, a directory this function creates (so it must not exist yet).
/// Only the names [`allowed_name`] accepts are written, each once. Returns the entry names. Test and
/// tooling use only: the owner's restore goes through [`read_tar_recording`], which records what it
/// created so an interrupted run cleans up exactly its own entries.
pub fn read_tar(input: impl Read, into: &Path) -> anyhow::Result<Vec<String>> {
    ensure!(!into.exists(), "the restore destination already exists");
    std::fs::create_dir(into).map_err(|_| anyhow::anyhow!("creating the restore directory failed"))?;
    read_tar_into(input, into)
}

/// Unpack into a directory the caller created exclusively; it must be empty (a test helper behind
/// [`read_tar`]).
pub fn read_tar_into(input: impl Read, into: &Path) -> anyhow::Result<Vec<String>> {
    read_tar_recording(input, into, |_, _| Ok(()))
}

pub(super) fn read_tar_recording(
    mut input: impl Read,
    into: &Path,
    mut created: impl FnMut(&Path, Option<&File>) -> anyhow::Result<()>,
) -> anyhow::Result<Vec<String>> {
    ensure!(into.is_dir(), "the restore directory is not a directory");
    ensure!(std::fs::read_dir(into)?.next().is_none(), "the restore directory is not empty");
    let mut names = Vec::new();
    let mut directories = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    // The manifest, the registry's database files, and at most the manifest reader's own blob
    // limit: an archive cannot make more entries than a snapshot this build would restore (checked
    // before creating one).
    let max_entries = crate::backup::MAX_INNER_MANIFEST_BLOBS + crate::backup::fixed_members();
    loop {
        let mut block = [0u8; BLOCK];
        if !read_exact(&mut input, &mut block)? {
            anyhow::bail!("the archive ended before its end-of-archive blocks");
        }
        if block.iter().all(|b| *b == 0) {
            let mut second = [0u8; BLOCK];
            read_exact_or_fail(&mut input, &mut second)?;
            ensure!(second.iter().all(|b| *b == 0), "the archive end-of-archive blocks are malformed");
            // Consume the rest of the stream to authenticated EOF (so age verifies the final chunk
            // before restore trusts or publishes any extracted file).
            let mut tail = [0u8; 8 * 1024];
            loop {
                let n = input
                    .read(&mut tail)
                    .map_err(|_| anyhow::anyhow!("the backup archive stream could not be read or authenticated"))?;
                if n == 0 {
                    break;
                }
                ensure!(tail[..n].iter().all(|b| *b == 0), "unexpected trailing data after the archive terminator");
            }
            break;
        }
        let leaf = field(&block[0..100]);
        let prefix = field(&block[345..500]);
        let name = if prefix.is_empty() { leaf } else { format!("{prefix}/{leaf}") };
        ensure!(allowed_name(&name), "a tar entry has a name this restore does not accept");
        ensure!(names.len() < max_entries, "the archive has more entries than a snapshot can list");
        ensure!(seen.insert(name.clone()), "a tar entry is a duplicate");
        let size = entry_size(&block[124..136]).context("a tar entry has a bad size")?;
        if crate::backup::is_manifest_member(&name) {
            ensure!(size <= crate::backup::MAX_INNER_MANIFEST_BYTES, "the snapshot manifest exceeds the byte limit");
        }
        let kind = block[156];
        ensure!(kind == b'0' || kind == 0, "a tar entry is not a regular file");
        let relative = Path::new(&name);
        let mut directory = into.to_path_buf();
        for part in relative.parent().into_iter().flat_map(Path::components) {
            directory.push(part);
            if directories.insert(directory.clone()) {
                std::fs::create_dir(&directory)?;
                created(&directory, None)?;
            }
        }
        let path = into.join(relative);
        let mut file =
            File::create_new(&path).map_err(|_| anyhow::anyhow!("writing a restored archive entry failed"))?;
        created(&path, Some(&file))?;
        let mut left = size;
        let mut chunk = vec![0u8; 64 * 1024];
        while left > 0 {
            let want = left.min(chunk.len() as u64) as usize;
            read_exact_or_fail(&mut input, &mut chunk[..want])?;
            file.write_all(&chunk[..want])?;
            left -= want as u64;
        }
        file.sync_all()?;
        // the data is padded to a block boundary
        let remainder = (size % BLOCK as u64) as usize;
        if remainder != 0 {
            let mut skip = vec![0u8; BLOCK - remainder];
            read_exact_or_fail(&mut input, &mut skip)?;
        }
        names.push(name);
    }
    Ok(names)
}

fn field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn octal(bytes: &[u8]) -> Option<u64> {
    let text = field(bytes);
    if text.is_empty() {
        return Some(0);
    }
    let digits = text.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

/// `true` when a whole block was read, `false` at a clean end of input.
fn read_exact(input: &mut impl Read, block: &mut [u8; BLOCK]) -> anyhow::Result<bool> {
    let mut filled = 0;
    while filled < BLOCK {
        let n = input
            .read(&mut block[filled..])
            .map_err(|_| anyhow::anyhow!("the backup archive stream could not be read or authenticated"))?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            anyhow::bail!("the archive ends in the middle of a header");
        }
        filled += n;
    }
    Ok(true)
}

fn read_exact_or_fail(input: &mut impl Read, bytes: &mut [u8]) -> anyhow::Result<()> {
    let mut filled = 0;
    while filled < bytes.len() {
        let n = input
            .read(&mut bytes[filled..])
            .map_err(|_| anyhow::anyhow!("the backup archive stream could not be read or authenticated"))?;
        if n == 0 {
            anyhow::bail!("the archive ends in the middle of a file");
        }
        filled += n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        root.join(format!("offsite-set-{name}-{:016x}", rand::random::<u64>()))
    }

    #[test]
    fn set_and_tar_errors_omit_paths_json_and_untrusted_entry_names() {
        let marker = "synthetic-set-tar-marker";
        let root = crate::offsite::Tree(temp(&format!("err-{marker}")));
        let missing_dir_err = format!("{:#}", Set::open(&root.0).err().unwrap());
        assert!(!missing_dir_err.contains(marker), "{missing_dir_err}");

        std::fs::create_dir(&root.0).unwrap();
        let missing_manifest_err = format!("{:#}", Set::open(&root.0).err().unwrap());
        assert!(!missing_manifest_err.contains(marker), "{missing_manifest_err}");

        std::fs::write(root.0.join("manifest.json"), format!("{{\"bad\":\"{marker}\"}}")).unwrap();
        let bad_json_err = format!("{:#}", Set::open(&root.0).err().unwrap());
        assert!(!bad_json_err.contains(marker), "{bad_json_err}");
        assert_eq!(bad_json_err, "the snapshot manifest is not the expected JSON");

        let tar = raw_tar(&[(&format!("../{marker}"), b"payload")]);
        let into = root.0.join("into");
        std::fs::create_dir(&into).unwrap();
        let tar_err = format!("{:#}", read_tar_into(&tar[..], &into).unwrap_err());
        assert!(!tar_err.contains(marker), "{tar_err}");
        assert_eq!(tar_err, "a tar entry has a name this restore does not accept");
    }

    #[test]
    fn a_set_round_trips_through_the_tar_and_keeps_only_relative_names() {
        let root = temp("roundtrip");
        let snapshot = root.join("chorus-20261117-040000-00c0ffee");
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&snapshot).unwrap();
        std::fs::create_dir_all(blobs.join("ab").join("ab")).unwrap();
        let hash = format!("{:x}", Sha256::digest(b"a blob"));
        std::fs::create_dir_all(blobs.join(&hash[..2]).join(&hash[2..4])).unwrap();
        std::fs::write(blobs.join(&hash[..2]).join(&hash[2..4]).join(&hash), b"a blob").unwrap();
        // `Set::open` checks the manifest against the database (L1), so the fixture has a real one.
        database_with_blobs(&snapshot.join("chorus.db"), &[(&hash, 6)]);
        let database_sha256 = sha256(&snapshot.join("chorus.db"));
        std::fs::write(
            snapshot.join("manifest.json"),
            format!(
                "{{\"format\":1,\"created_at_ms\":1763000000000,\"database_sha256\":\"{database_sha256}\",\
                  \"blobs\":[{{\"hash\":\"{hash}\",\"size\":6}}]}}"
            ),
        )
        .unwrap();
        let set = Set::open(&snapshot).unwrap();
        assert_eq!(set.backup_id(), "00c0ffee");
        let mut tar = Vec::new();
        let written = write_tar(&set, &mut tar).unwrap();
        assert_eq!(written as usize, tar.len());
        let into = root.join("unpacked");
        let names = read_tar(&tar[..], &into).unwrap();
        let blob_name = format!("blobs/{}/{}/{hash}", &hash[..2], &hash[2..4]);
        assert_eq!(
            names,
            vec!["snapshot/manifest.json".to_string(), "snapshot/chorus.db".to_string(), blob_name.clone()]
        );
        assert_eq!(
            std::fs::read(into.join("snapshot/chorus.db")).unwrap(),
            std::fs::read(snapshot.join("chorus.db")).unwrap()
        );
        assert_eq!(std::fs::read(into.join(&blob_name)).unwrap(), b"a blob");

        // A same-size change after the snapshot was made is refused while packing (Astra R8-4).
        std::fs::write(blobs.join(&hash[..2]).join(&hash[2..4]).join(&hash), b"a blub").unwrap();
        let error = write_tar(&Set::open(&snapshot).unwrap(), &mut Vec::new()).unwrap_err();
        assert_eq!(format!("{error:#}"), "a snapshot file does not match its manifest's digest");
        // The database too: changed after it was opened, before it was packed.
        let set = Set::open(&snapshot).unwrap();
        let mut database = std::fs::read(snapshot.join("chorus.db")).unwrap();
        database[0] ^= 1;
        std::fs::write(snapshot.join("chorus.db"), &database).unwrap();
        let error = write_tar(&set, &mut Vec::new()).unwrap_err();
        assert_eq!(format!("{error:#}"), "a snapshot file does not match its manifest's digest");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Astra R2-10: a member of 8 GiB or more (a large database) gets a size the reader takes back
    /// exactly, at the boundary and far past it, without writing a byte of its data; below it the
    /// field stays octal. A negative or oversized base-256 size is refused.
    #[test]
    fn a_member_past_eight_gib_round_trips_its_size() {
        for size in [0, 1, OCTAL_LIMIT - 1, OCTAL_LIMIT, OCTAL_LIMIT + 1, 3 * OCTAL_LIMIT + 7, u64::MAX] {
            let mut block = Vec::new();
            header(&mut block, "snapshot/chorus.db", size).unwrap();
            assert_eq!(block.len(), BLOCK);
            assert_eq!(entry_size(&block[124..136]), Some(size), "{size}");
            assert_eq!(block[124] & 0x80 != 0, size >= OCTAL_LIMIT, "octal below 8 GiB only: {size}");
            // and the checksum the header carries still matches (tar refuses a header otherwise)
            let mut summed = block.clone();
            summed[148..156].fill(b' ');
            let sum: u32 = summed.iter().map(|b| u32::from(*b)).sum();
            assert_eq!(octal(&block[148..155]), Some(u64::from(sum)));
        }
        let mut negative = [0u8; 12];
        negative[0] = 0xff;
        assert_eq!(entry_size(&negative), None);
        let mut too_big = [0u8; 12];
        too_big[0] = 0x80;
        too_big[3] = 1;
        assert_eq!(entry_size(&too_big), None);
    }

    /// Astra R2-10, through the reader: an archive whose database member says 8 GiB + 1 is read as
    /// that size (it then ends early, as this synthetic stream holds no data), never as a bad size.
    #[test]
    fn the_reader_takes_a_base_256_size() {
        let root = crate::offsite::Tree(temp("big"));
        std::fs::create_dir(&root.0).unwrap();
        let mut tar = Vec::new();
        header(&mut tar, "snapshot/chorus.db", OCTAL_LIMIT + 1).unwrap();
        tar.extend_from_slice(&[0u8; 4096]);
        let error = format!("{:#}", read_tar_into(&tar[..], &root.0).unwrap_err());
        assert_eq!(error, "the archive ends in the middle of a file");
    }

    /// Every member header of a tar this module wrote: (name, mode field).
    fn member_modes(tar: &[u8]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + BLOCK <= tar.len() && tar[at..at + BLOCK].iter().any(|b| *b != 0) {
            let block = &tar[at..at + BLOCK];
            let size = octal(&block[124..136]).unwrap();
            out.push((field(&block[0..100]), field(&block[100..108])));
            at += BLOCK + (size as usize).div_ceil(BLOCK) * BLOCK;
        }
        out
    }

    /// Astra R2-6: every member - the database, the manifest and each attachment - is written
    /// owner-only, so a manual `tar -xf` never makes the plaintext readable by other accounts.
    #[test]
    fn every_member_is_written_owner_only() {
        let root = crate::offsite::Tree(temp("modes"));
        let (snapshot, _) = small_set(&root.0);
        let mut tar = Vec::new();
        write_tar(&Set::open(&snapshot).unwrap(), &mut tar).unwrap();
        let modes = member_modes(&tar);
        assert_eq!(modes.len(), 3, "{modes:?}");
        for (name, mode) in &modes {
            assert_eq!(mode, "0000600", "{name}");
        }
    }

    /// Astra R2-6, the manual path OPS §5 documents: even with the usual 022 umask, `tar -xf` of the
    /// set leaves no file another account can read (Unix only: the system `tar`).
    #[cfg(unix)]
    #[test]
    fn a_manual_extraction_under_umask_022_leaves_no_readable_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::offsite::Tree(temp("manual"));
        let (snapshot, _) = small_set(&root.0);
        let tar_path = root.0.join("set.tar");
        let mut file = File::create(&tar_path).unwrap();
        write_tar(&Set::open(&snapshot).unwrap(), &mut file).unwrap();
        drop(file);
        let out = root.0.join("out");
        std::fs::create_dir(&out).unwrap();
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg("umask 022 && tar -xf \"$1\" -C \"$2\"")
            .arg("sh")
            .arg(&tar_path)
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success());
        let mut stack = vec![out];
        let mut files = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let meta = entry.metadata().unwrap();
                if meta.is_dir() {
                    stack.push(entry.path());
                } else {
                    files += 1;
                    assert_eq!(meta.permissions().mode() & 0o077, 0, "{:?}", entry.path());
                }
            }
        }
        assert_eq!(files, 3);
    }

    /// A one-blob snapshot directory with its pool, as `Set::open` reads it; returns it and the
    /// blob's hash.
    fn small_set(root: &Path) -> (PathBuf, String) {
        let snapshot = root.join("chorus-20261117-040000-00c0ffee");
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&snapshot).unwrap();
        let hash = format!("{:x}", Sha256::digest(b"a blob"));
        std::fs::create_dir_all(blobs.join(&hash[..2]).join(&hash[2..4])).unwrap();
        std::fs::write(blobs.join(&hash[..2]).join(&hash[2..4]).join(&hash), b"a blob").unwrap();
        database_with_blobs(&snapshot.join("chorus.db"), &[(&hash, 6)]);
        let database_sha256 = sha256(&snapshot.join("chorus.db"));
        std::fs::write(
            snapshot.join("manifest.json"),
            format!(
                "{{\"format\":1,\"created_at_ms\":1763000000000,\"database_sha256\":\"{database_sha256}\",\
                  \"blobs\":[{{\"hash\":\"{hash}\",\"size\":6}}]}}"
            ),
        )
        .unwrap();
        (snapshot, hash)
    }

    /// A snapshot database that marks `blobs` complete (the inventory `Set::open` now checks).
    fn database_with_blobs(path: &Path, blobs: &[(&str, u64)]) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        for (hash, size) in blobs {
            conn.execute("INSERT INTO blob VALUES (?1, ?2, 1)", rusqlite::params![hash, *size as i64]).unwrap();
        }
    }

    /// One database row per hash `{i:064x}` with size 1: the 100,000-blob fixture's inventory.
    fn database_with_a_hundred_thousand_blobs(path: &Path) {
        let mut conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut insert = tx.prepare("INSERT INTO blob VALUES (?1, 1, 1)").unwrap();
            for i in 0..100_000u32 {
                insert.execute([format!("{i:064x}")]).unwrap();
            }
        }
        tx.commit().unwrap();
    }

    fn sha256(path: &Path) -> String {
        format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
    }

    /// A ustar header built here, exactly as a hostile archive would carry it: no validation.
    fn raw_header(name: &str, size: u64) -> [u8; BLOCK] {
        let mut block = [0u8; BLOCK];
        put(&mut block[0..100], name.as_bytes());
        put(&mut block[100..108], b"0000644\0");
        put(&mut block[108..116], b"0000000\0");
        put(&mut block[116..124], b"0000000\0");
        put(&mut block[124..136], format!("{size:011o}\0").as_bytes());
        put(&mut block[136..148], b"00000000000\0");
        block[156] = b'0';
        put(&mut block[257..263], b"ustar\0");
        put(&mut block[263..265], b"00");
        for byte in &mut block[148..156] {
            *byte = b' ';
        }
        let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
        put(&mut block[148..156], format!("{sum:06o}\0 ").as_bytes());
        block
    }

    fn raw_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data) in entries {
            tar.extend_from_slice(&raw_header(name, data.len() as u64));
            tar.extend_from_slice(data);
            let remainder = data.len() % BLOCK;
            if remainder != 0 {
                tar.extend(std::iter::repeat_n(0u8, BLOCK - remainder));
            }
        }
        tar.extend_from_slice(&[0u8; BLOCK * 2]);
        tar
    }

    #[test]
    fn only_the_names_the_writer_produces_are_unpacked() {
        assert!(allowed_name("snapshot/manifest.json"));
        assert!(allowed_name("snapshot/chorus.db"));
        let hash = "ab".repeat(32);
        assert!(allowed_name(&format!("blobs/ab/ab/{hash}")));
        assert!(!allowed_name(&format!("blobs/AB/ab/{hash}")));
        assert!(!allowed_name(&format!("blobs/ab/ab/{}", hash.to_uppercase())));
        assert!(!allowed_name(&format!("blobs/ac/ab/{hash}")));
        assert!(!allowed_name("notes.txt"));
        assert!(!allowed_name("snapshot/other.json"));
    }

    #[test]
    fn a_hostile_archive_member_is_refused_before_any_path_is_built() {
        // Every shape a Windows or Unix path parser could interpret: backslashes, drive and UNC
        // prefixes, absolute paths, traversal, an unknown name and a duplicate.
        let cases: [&[u8]; 7] = [
            b"..\\outside.txt",
            b"C:\\outside.txt",
            b"C:outside.txt",
            b"\\\\server\\share\\outside.txt",
            b"/absolute.txt",
            b"../outside.txt",
            b"notes.txt",
        ];
        for name in cases {
            let name = std::str::from_utf8(name).unwrap();
            let root = temp("hostile");
            std::fs::create_dir_all(&root).unwrap();
            let sentinel = root.join("sentinel.txt");
            std::fs::write(&sentinel, b"untouched").unwrap();
            let tar = raw_tar(&[(name, b"payload")]);
            let into = root.join("into");
            let error = read_tar(&tar[..], &into).unwrap_err();
            assert!(format!("{error:#}").contains("does not accept"), "{name}: {error:#}");
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched");
            assert!(!root.join("outside.txt").exists(), "{name} escaped");
            assert!(!into.join("outside.txt").exists());
            std::fs::remove_dir_all(&root).unwrap();
        }
        // the same entry twice is refused, too
        let root = temp("duplicate");
        std::fs::create_dir_all(&root).unwrap();
        let tar = raw_tar(&[("snapshot/chorus.db", b"one"), ("snapshot/chorus.db", b"two")]);
        let error = read_tar(&tar[..], &root.join("into")).unwrap_err();
        assert!(format!("{error:#}").contains("duplicate"), "{error:#}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_name_that_climbs_out_is_refused_by_the_writer_too() {
        let mut tar = Vec::new();
        header(&mut tar, "../escape", 0).unwrap_err();
        header(&mut tar, "/absolute", 0).unwrap_err();
        header(&mut tar, "..\\escape", 0).unwrap_err();
        header(&mut tar, "C:escape", 0).unwrap_err();
    }

    #[test]
    fn a_truncated_archive_is_an_error_not_a_short_file() {
        let root = temp("truncated");
        std::fs::create_dir_all(&root).unwrap();
        let mut tar = Vec::new();
        header(&mut tar, "snapshot/chorus.db", 2000).unwrap();
        tar.extend_from_slice(&[7u8; 100]); // 100 bytes of a 2000-byte file
        let into = root.join("into");
        assert!(read_tar(&tar[..], &into).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The set's files are produced one at a time: a blob that disappears after the iterator is
    /// made is seen by a later step, not by the call that made the iterator. (A `Vec` built up
    /// front would have stat'ed - and so checked - every blob before the first entry is read, and
    /// would hold 100k paths for a 100k-blob set.)
    #[test]
    fn entries_builds_one_path_at_a_time() {
        let root = temp("lazy");
        let snapshot = root.join("chorus-20261117-040000-00c0ffee");
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&snapshot).unwrap();
        let hashes = ["ab".repeat(32), "cd".repeat(32)];
        for hash in &hashes {
            let path = blobs.join(&hash[..2]).join(&hash[2..4]);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(hash), b"x").unwrap();
        }
        database_with_blobs(&snapshot.join("chorus.db"), &[(&hashes[0], 1), (&hashes[1], 1)]);
        std::fs::write(
            snapshot.join("manifest.json"),
            format!(
                "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[\
                 {{\"hash\":\"{}\",\"size\":1}},{{\"hash\":\"{}\",\"size\":1}}]}}",
                hashes[0], hashes[1]
            ),
        )
        .unwrap();
        let set = Set::open(&snapshot).unwrap();
        let mut entries = set.entries();
        // the two files that always come first
        assert_eq!(entries.next().unwrap().unwrap().0, "snapshot/manifest.json");
        assert_eq!(entries.next().unwrap().unwrap().0, "snapshot/chorus.db");
        // remove the first blob after the iterator was made, before it is asked for it
        std::fs::remove_file(blobs.join(&hashes[0][..2]).join(&hashes[0][2..4]).join(&hashes[0])).unwrap();
        let rest: Vec<_> = entries.collect();
        assert_eq!(rest.len(), 2, "one entry per blob");
        assert!(rest[0].is_err(), "the removed blob is an error at its step: {:?}", rest[0]);
        assert!(rest[1].is_ok(), "the next blob is unaffected");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// L1: a manifest that lost an entry (still valid JSON) is refused when the set is opened, before
    /// a receipt can exist for it.
    #[test]
    fn a_set_whose_manifest_omits_a_complete_blob_is_refused_at_open() {
        let root = crate::offsite::Tree(temp("inventory"));
        std::fs::create_dir_all(&root.0).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = root.0.join("data");
        let contents = b"attachment";
        let hash = format!("{:x}", Sha256::digest(contents));
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO blob (hash, size, mime, stored_at, uploaded_by, received, is_complete)
             VALUES (?1, ?2, 'text/plain', 0, 'test', ?2, 1)",
            rusqlite::params![&hash, contents.len() as i64],
        )
        .unwrap();
        drop(conn);
        let blob = crate::blobs::sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, contents).unwrap();
        let snapshot = crate::backup::create(&cfg, None).unwrap();
        let path = snapshot.join("manifest.json");
        let mut manifest: crate::backup::Manifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(manifest.blobs.len(), 1);
        // The recovered manifest lost its one complete entry, but is still valid JSON.
        manifest.blobs.clear();
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = Set::open(&snapshot).err().expect("a manifest that omits a complete blob is refused");
        assert_eq!(
            format!("{error:#}"),
            "the snapshot manifest's blob inventory differs from the complete blobs in its database"
        );
    }

    #[test]
    fn long_names_use_the_prefix_field() {
        let leaf = "x".repeat(90);
        let name = format!("{}/{leaf}", "directory/".repeat(8).trim_end_matches('/'));
        assert!(name.len() > 100);
        let (prefix, leaf) = split_name(&name);
        assert!(prefix.len() <= 155 && leaf.len() <= 100);
        assert_eq!(format!("{prefix}/{leaf}"), name);
    }

    #[test]
    fn a_hundred_thousand_blobs_stay_within_the_documented_manifest_bound() {
        // The manifest is held in memory (the JSON is parsed whole): about 120 bytes per blob - a
        // 64-character hash, a size and the punctuation - so 100,000 blobs is roughly 12 MB. This
        // pins that count; `entries()` is where each path is built, one at a time.
        let root = temp("blobs-100k");
        let snapshot = root.join("chorus-20261117-040000-00c0ffee");
        std::fs::create_dir_all(&snapshot).unwrap();
        database_with_a_hundred_thousand_blobs(&snapshot.join("chorus.db"));
        let mut blobs = String::new();
        for i in 0..100_000u32 {
            let hash = format!("{i:064x}");
            if i > 0 {
                blobs.push(',');
            }
            blobs.push_str(&format!("{{\"hash\":\"{hash}\",\"size\":1}}"));
        }
        std::fs::write(
            snapshot.join("manifest.json"),
            format!("{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[{blobs}]}}"),
        )
        .unwrap();
        let set = Set::open(&snapshot).unwrap();
        assert_eq!(set.snapshot().blob_count(), 100_000);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn read_tar_refuses_an_oversized_manifest_header_before_writing_to_disk() {
        let root = crate::offsite::Tree(temp("oversized-tar-manifest"));
        let into = root.0.join("into");
        std::fs::create_dir_all(&into).unwrap();
        let header = raw_header("snapshot/manifest.json", 64 * 1024 * 1024 + 1);
        let error = read_tar_into(&header[..], &into).unwrap_err();
        assert!(format!("{error:#}").contains("manifest exceeds the byte limit"), "{error:#}");
        assert!(!into.join("snapshot/manifest.json").exists(), "oversized manifest must not be written to disk");
    }

    #[test]
    fn write_tar_refuses_manifest_that_changed_after_open() {
        let root = crate::offsite::Tree(temp("manifest-changed"));
        let snapshot = root.0.join("chorus-20261117-040000-00c0ffee");
        std::fs::create_dir_all(&snapshot).unwrap();
        database_with_blobs(&snapshot.join("chorus.db"), &[]);
        let manifest_path = snapshot.join("manifest.json");
        std::fs::write(&manifest_path, "{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[]}")
            .unwrap();
        let set = Set::open(&snapshot).unwrap();
        // Same length, different content, then different length: both must be rejected.
        std::fs::write(&manifest_path, "{\"format\":2,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[]}")
            .unwrap();
        let mut tar = Vec::new();
        assert!(write_tar(&set, &mut tar).is_err());
        std::fs::write(&manifest_path, "{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[]}   ")
            .unwrap();
        tar.clear();
        assert!(write_tar(&set, &mut tar).is_err());
    }

    #[test]
    fn read_tar_requires_two_zero_terminator_blocks_and_clean_eof() {
        let valid = raw_tar(&[("snapshot/chorus.db", b"db")]);
        // Truncated before any zero terminator block (clean EOF right after file data).
        let no_terminator = &valid[..valid.len() - BLOCK * 2];
        let root = crate::offsite::Tree(temp("tar-term"));
        let into_a = root.0.join("a");
        std::fs::create_dir_all(&into_a).unwrap();
        assert!(read_tar_into(no_terminator, &into_a).is_err(), "EOF without terminator blocks must fail");

        // Only one zero terminator block instead of two.
        let one_zero = &valid[..valid.len() - BLOCK];
        let into_b = root.0.join("b");
        std::fs::create_dir_all(&into_b).unwrap();
        assert!(read_tar_into(one_zero, &into_b).is_err(), "a single zero block must fail");

        // Trailing non-zero data after the two zero terminator blocks.
        let mut trailing_junk = valid.clone();
        trailing_junk.extend_from_slice(b"junk");
        let into_c = root.0.join("c");
        std::fs::create_dir_all(&into_c).unwrap();
        assert!(read_tar_into(&trailing_junk[..], &into_c).is_err(), "trailing non-zero bytes must fail");
    }

    #[test]
    fn set_and_tar_errors_omit_duplicate_blob_names_marked_paths_and_midstream_errors() {
        let marker = "synthetic-r8-8-marker";
        let root = crate::offsite::Tree(temp(&format!("r8-8-{marker}")));
        std::fs::create_dir_all(&root.0).unwrap();

        // 1. Valid-but-duplicate blob name must not echo the blob hash.
        let hash = format!("cafe{}", "0".repeat(60));
        let blob_name = format!("blobs/ca/fe/{hash}");
        let dup_tar = raw_tar(&[(&blob_name, b"one"), (&blob_name, b"two")]);
        let dup_into = root.0.join("dup");
        std::fs::create_dir(&dup_into).unwrap();
        let dup_err = format!("{:#}", read_tar_into(&dup_tar[..], &dup_into).unwrap_err());
        assert!(!dup_err.contains(&hash), "duplicate tar error leaked blob hash: {dup_err}");

        // 2. Failing marked path in read_tar / read_tar_into must not echo path marker.
        let existing_err = format!("{:#}", read_tar(&dup_tar[..], &dup_into).unwrap_err());
        assert!(!existing_err.contains(marker), "read_tar existing-dir error leaked path: {existing_err}");
        let nonempty = root.0.join("nonempty");
        std::fs::create_dir(&nonempty).unwrap();
        std::fs::write(nonempty.join("x"), b"1").unwrap();
        let nonempty_err = format!("{:#}", read_tar_into(&dup_tar[..], &nonempty).unwrap_err());
        assert!(!nonempty_err.contains(marker), "nonempty error leaked path: {nonempty_err}");

        // 3. Mid-stream reader error (simulating an age chunk failure after a valid header).
        struct FailMidStream {
            head: Vec<u8>,
            pos: usize,
            marker: &'static str,
        }
        impl Read for FailMidStream {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos < self.head.len() {
                    let n = (self.head.len() - self.pos).min(buf.len());
                    buf[..n].copy_from_slice(&self.head[self.pos..self.pos + n]);
                    self.pos += n;
                    return Ok(n);
                }
                Err(std::io::Error::other(format!("age inner detail {}", self.marker)))
            }
        }
        let header = raw_header(&blob_name, 100);
        let mid_into = root.0.join("mid");
        std::fs::create_dir(&mid_into).unwrap();
        let mid_err = format!(
            "{:#}",
            read_tar_into(FailMidStream { head: header.to_vec(), pos: 0, marker: "age-mid-marker" }, &mid_into)
                .unwrap_err()
        );
        assert!(!mid_err.contains("age-mid-marker"), "mid-stream error leaked inner detail: {mid_err}");

        // 4. Direct Set::entries missing blob error must not echo blob hash or path marker.
        let snap = root.0.join("chorus-20261122-000000-00000001");
        std::fs::create_dir(&snap).unwrap();
        // The database lists it (so `Set::open`'s inventory check passes); the file is missing.
        database_with_blobs(&snap.join("chorus.db"), &[(&hash, 4)]);
        std::fs::write(
            snap.join("manifest.json"),
            format!(
                "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[{{\"hash\":\"{hash}\",\"size\":4}}]}}"
            ),
        )
        .unwrap();
        let set = Set::open(&snap).unwrap();
        let entries_err = format!("{:#}", set.entries().find_map(Result::err).expect("missing blob should error"));
        assert!(!entries_err.contains(&hash), "Set::entries error leaked blob hash: {entries_err}");
        assert!(!entries_err.contains(marker), "Set::entries error leaked path marker: {entries_err}");
    }
}
