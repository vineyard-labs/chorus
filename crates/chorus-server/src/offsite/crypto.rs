//! `age` (X25519) wrapping for offsite backups (D-165): streaming in both directions, and the
//! identity file the owner makes on their own PC.
//!
//! The server only ever holds the public half (`offsite.recipient`, `age1…`). Encryption streams:
//! nothing is buffered here beyond `age`'s own small internal buffers.

use std::io::{Read, Write};
use std::path::Path;

use age::secrecy::ExposeSecret;
use anyhow::{Context, ensure};

/// The `age` file magic; the first line of every age file.
pub const MAGIC: &[u8] = b"age-encryption.org/v1\n";

/// A new identity and its public half (the identity string starts `AGE-SECRET-KEY-1`).
pub fn keygen() -> (String, String) {
    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public().to_string();
    (identity.to_string().expose_secret().to_string(), recipient)
}

/// Parse a recipient (`age1…`), refusing anything else with a message that names no key material.
pub fn recipient(text: &str) -> anyhow::Result<age::x25519::Recipient> {
    text.trim()
        .parse::<age::x25519::Recipient>()
        .map_err(|_| anyhow::anyhow!("offsite.recipient is not an age1… public key"))
}

/// Parse an identity (`AGE-SECRET-KEY-1…`) from a file's text or the command line.
pub fn identity(text: &str) -> anyhow::Result<age::x25519::Identity> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#')).unwrap_or_default();
    ensure!(!line.is_empty(), "the identity file is empty");
    line.parse::<age::x25519::Identity>()
        .map_err(|_| anyhow::anyhow!("the identity file is not an AGE-SECRET-KEY-1… key"))
}

/// Encrypt to `recipient` while `produce` writes the plaintext; `age` streams it through.
pub fn encrypt(
    recipient: &age::x25519::Recipient,
    out: &mut dyn Write,
    produce: impl FnOnce(&mut dyn Write) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let encryptor = age::Encryptor::with_recipients(std::iter::once(recipient as &dyn age::Recipient))
        .context("age could not start encrypting")?;
    let mut writer = encryptor.wrap_output(out).context("age could not wrap the output")?;
    produce(&mut writer)?;
    writer.finish().context("age could not finish the file")?;
    Ok(())
}

/// Decrypt `input` (an age stream) into `out` with one identity.
pub fn decrypt(identity: &age::x25519::Identity, input: &mut dyn Read, out: &mut dyn Write) -> anyhow::Result<u64> {
    let decryptor = age::Decryptor::new(input).map_err(|_| anyhow::anyhow!("this is not an age file"))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|_| anyhow::anyhow!("this identity cannot open the backup"))?;
    std::io::copy(&mut reader, out)
        .map_err(|_| anyhow::anyhow!("the encrypted stream could not be decrypted or authenticated"))
}

/// A `Read` of the decrypted stream, for a caller that unpacks while it reads (the CLI restore).
pub fn decrypt_reader<'a>(
    identity: &'a age::x25519::Identity,
    input: Box<dyn Read + 'a>,
) -> anyhow::Result<Box<dyn Read + 'a>> {
    let decryptor = age::Decryptor::new(input).map_err(|_| anyhow::anyhow!("this is not an age file"))?;
    let reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|_| anyhow::anyhow!("this identity cannot open the backup"))?;
    Ok(Box::new(reader))
}

/// Whether `bytes` start like an age file.
pub fn is_age(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// Whether a header line ends the header: age v1 writes the MAC line as `--- <43 base64
/// characters>`. The drafts' bare `---` is treated the same way. (The pinned `age` crate has a
/// header parser, but it is `pub(crate)` at 0.12.1 and not re-exported, so the line is recognised
/// here instead; `real_age_output_ends_its_header_with_the_mac_line` pins the wire syntax.)
fn is_header_terminator(line: &str) -> bool {
    line.trim_start().starts_with("---")
}

/// The first stanza's tag (`X25519` for an `age1…` recipient), read from the header without
/// decrypting. The recipient key itself is not in the header — the stanza's second field is the
/// ephemeral share — so a check that a backup was encrypted *to* a particular recipient can only
/// compare its manifest (see `offsite::check`).
pub fn stanza_tag(bytes: &[u8]) -> Option<String> {
    if !is_age(bytes) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    text.lines()
        .take_while(|line| !is_header_terminator(line))
        .find_map(|line| line.strip_prefix("-> "))
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_string)
}

/// Write a new identity file for the owner's PC: 0600 where the platform has modes, set when the
/// file is created (never a chmod after the private key is already on disk), and never overwriting
/// an existing file (a lost key cannot be regenerated).
pub fn write_identity_file(path: &Path, identity: &str) -> anyhow::Result<()> {
    ensure!(!path.exists(), "refusing to overwrite an existing identity file");
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(windows)]
    crate::private_fs::windows::write_identity(path, format!("{identity}\n").as_bytes())?;
    #[cfg(not(windows))]
    {
        let mut file = open_new_identity(path)?;
        file.write_all(identity.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_new_identity(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        root.join(format!("offsite-crypto-{name}-{:016x}", rand::random::<u64>()))
    }

    #[test]
    fn a_generated_identity_encrypts_and_decrypts_a_stream() {
        let (secret, public) = keygen();
        assert!(secret.starts_with("AGE-SECRET-KEY-1"), "{secret}");
        assert!(public.starts_with("age1"), "{public}");
        let recipient = recipient(&public).unwrap();
        let identity = identity(&format!("# a comment\n{secret}\n")).unwrap();
        let plaintext = b"the backup set, many blocks of it".repeat(2000);
        let mut ciphertext = Vec::new();
        encrypt(&recipient, &mut ciphertext, |out| {
            out.write_all(&plaintext)?;
            Ok(())
        })
        .unwrap();
        assert!(is_age(&ciphertext));
        assert_eq!(stanza_tag(&ciphertext).as_deref(), Some("X25519"));
        let mut decrypted = Vec::new();
        let n = decrypt(&identity, &mut &ciphertext[..], &mut decrypted).unwrap();
        assert_eq!(n as usize, plaintext.len());
        assert_eq!(decrypted, plaintext);
        // age encrypts but does not compress, so the payload is not literally present
        assert!(!ciphertext.windows(16).any(|w| w == &plaintext[..16]));
    }

    #[test]
    fn another_identity_cannot_open_it() {
        let (_, public) = keygen();
        let (other, _) = keygen();
        let recipient = recipient(&public).unwrap();
        let mut ciphertext = Vec::new();
        encrypt(&recipient, &mut ciphertext, |out| {
            out.write_all(b"secret")?;
            Ok(())
        })
        .unwrap();
        let error = decrypt(&identity(&other).unwrap(), &mut &ciphertext[..], &mut Vec::new()).unwrap_err();
        assert!(!error.to_string().contains(&other), "the identity leaked into the error: {error}");
    }

    #[test]
    fn write_identity_existing_file_error_omits_secret_path() {
        let marker = "synthetic-key-path-marker";
        let root = crate::offsite::Tree(temp(&format!("id-{marker}")));
        std::fs::create_dir(&root.0).unwrap();
        let path = root.0.join(format!("{marker}.key"));
        std::fs::write(&path, b"existing").unwrap();
        let error = format!("{:#}", write_identity_file(&path, "AGE-SECRET-KEY-1TEST").unwrap_err());
        assert!(!error.contains(marker), "existing identity error leaked path: {error}");
    }

    #[test]
    fn garbage_and_wrong_keys_are_refused_without_key_material() {
        assert!(!is_age(b"not an age file"));
        assert_eq!(stanza_tag(b"not an age file"), None);
        let error = decrypt(&identity(&keygen().0).unwrap(), &mut &b"hello"[..], &mut Vec::new()).unwrap_err();
        assert!(error.to_string().contains("not an age file"), "{error}");
        let error = match recipient("not-a-key") {
            Ok(_) => panic!("a bogus recipient parsed"),
            Err(error) => error,
        };
        assert!(!error.to_string().contains("not-a-key"), "{error}");
        let error = match identity("not-a-key") {
            Ok(_) => panic!("a bogus identity parsed"),
            Err(error) => error,
        };
        assert!(!error.to_string().contains("not-a-key"), "{error}");
    }

    #[test]
    fn a_stanza_after_the_header_terminator_is_not_read() {
        // A real header ends with the MAC line, `--- <43 base64 characters>`; anything after it is
        // payload, never a stanza.
        let real = format!("age-encryption.org/v1\n-> X25519 abc\nxyz\n--- {}\n", "A".repeat(43));
        assert_eq!(stanza_tag(real.as_bytes()).as_deref(), Some("X25519"));
        let tail = format!("age-encryption.org/v1\n--- {}\n-> X25519 ignored\nabc\n", "B".repeat(43));
        assert_eq!(stanza_tag(tail.as_bytes()), None);
        // the bare `---` of the drafts is a terminator too
        assert_eq!(stanza_tag(b"age-encryption.org/v1\n---\n-> X25519 ignored\n"), None);
        assert_eq!(
            stanza_tag(b"age-encryption.org/v1\n-> X25519 abc\n---\n-> X25519 ignored\n").as_deref(),
            Some("X25519")
        );
    }

    #[test]
    fn real_age_output_ends_its_header_with_the_mac_line() {
        let (_, public) = keygen();
        let recipient = recipient(&public).unwrap();
        let mut ciphertext = Vec::new();
        encrypt(&recipient, &mut ciphertext, |out| {
            out.write_all(b"a backup set")?;
            Ok(())
        })
        .unwrap();
        let text = String::from_utf8_lossy(&ciphertext);
        let terminator = text.lines().find(|line| line.starts_with("---")).expect("an age header has a MAC line");
        assert!(terminator.starts_with("--- "), "real age writes `--- <MAC>`, not a bare ---: {terminator:?}");
        assert!(terminator.len() > 4, "{terminator:?}");
        assert_eq!(stanza_tag(&ciphertext).as_deref(), Some("X25519"));
    }

    #[cfg(unix)]
    #[test]
    fn an_identity_file_is_owner_only_from_its_creation() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "CHORUS_TEST_IDENTITY_MODE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new("sh")
                .args(["-c", "umask 022; exec \"$@\"", "chorus-mode-test"])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "offsite::crypto::tests::an_identity_file_is_owner_only_from_its_creation"])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = crate::offsite::Tree(temp("mode"));
        std::fs::create_dir(&dir.0).unwrap();
        let file = open_new_identity(&dir.0.join("offsite.key")).unwrap();
        let metadata = file.metadata().unwrap();
        assert_eq!(metadata.len(), 0, "inspect the handle before the first write");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn decrypt_errors_omit_underlying_age_details() {
        let (secret, public) = keygen();
        let (other, _) = keygen();
        let secret = identity(&secret).unwrap();
        let other = identity(&other).unwrap();
        let recipient = recipient(&public).unwrap();
        let mut ciphertext = Vec::new();
        encrypt(&recipient, &mut ciphertext, |out| {
            out.write_all(b"payload")?;
            Ok(())
        })
        .unwrap();

        let mut out = Vec::new();
        let bad_header = format!("{:#}", decrypt(&secret, &mut &b"not-an-age-header"[..], &mut out).unwrap_err());
        assert_eq!(bad_header, "this is not an age file");
        let bad_stream = match decrypt_reader(&secret, Box::new(&b"not-an-age-header"[..])) {
            Ok(_) => panic!("non-age bytes should fail"),
            Err(error) => format!("{error:#}"),
        };
        assert_eq!(bad_stream, "this is not an age file");

        let wrong_key = format!("{:#}", decrypt(&other, &mut &ciphertext[..], &mut out).unwrap_err());
        assert_eq!(wrong_key, "this identity cannot open the backup");
        let wrong_stream = match decrypt_reader(&other, Box::new(ciphertext.as_slice())) {
            Ok(_) => panic!("wrong key should fail"),
            Err(error) => format!("{error:#}"),
        };
        assert_eq!(wrong_stream, "this identity cannot open the backup");
    }

    #[test]
    fn an_identity_file_is_written_once_and_never_overwritten() {
        let dir = temp("file");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("offsite.key");
        let (secret, public) = keygen();
        write_identity_file(&path, &secret).unwrap();
        let read = std::fs::read_to_string(&path).unwrap();
        assert_eq!(identity(&read).unwrap().to_public().to_string(), public);
        assert!(write_identity_file(&path, &keygen().0).is_err(), "an existing key is never replaced");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
