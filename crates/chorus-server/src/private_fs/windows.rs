use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use windows_permissions::constants::{AceType, SeObjectType, SecurityInformation};
use windows_permissions::wrappers::{
    ConvertSecurityDescriptorToStringSecurityDescriptor, GetNamedSecurityInfo, GetSecurityInfo, SetNamedSecurityInfo,
    SetSecurityInfo,
};
use windows_permissions::{LocalBox, SecurityDescriptor, Sid};
use winsafe::{HACCESSTOKEN, HFILE, SECURITY_ATTRIBUTES, TokenInfo, co};

fn os_error(error: co::ERROR) -> io::Error {
    io::Error::from_raw_os_error(error.raw() as i32)
}

fn user_sid() -> io::Result<String> {
    let token = HACCESSTOKEN::GetCurrentThreadEffectiveToken();
    let TokenInfo::User(user) = token.GetTokenInformation(co::TOKEN_INFORMATION_CLASS::User).map_err(os_error)? else {
        return Err(io::Error::other("Windows did not return the effective user"));
    };
    let sid = user.User.Sid().ok_or_else(|| io::Error::other("the effective user has no SID"))?;
    winsafe::ConvertSidToStringSid(sid).map_err(os_error)
}

pub(crate) fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|path| !path.contains('\0'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid Windows path"))
}

/// Apply an owner-only DACL as part of the exclusive create call. A protected DACL prevents
/// inheritance from a shared parent. Directories pass the allowance on to their descendants.
fn with_private_acl<T>(
    path: &Path,
    inherit: &str,
    create: impl FnOnce(&str, &SECURITY_ATTRIBUTES<'_>) -> winsafe::SysResult<T>,
) -> io::Result<T> {
    let name =
        path.file_name().and_then(|name| name.to_str()).filter(|name| !name.contains([':', '\0'])).ok_or_else(
            || io::Error::new(io::ErrorKind::InvalidInput, "invalid Windows file name for a private file"),
        )?;
    // A colon selects an alternate stream, whose ACL is the existing file's ACL. Use an
    // ordinary leaf and the canonical parent so the native call cannot interpret DOS aliases.
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let parent = parent.canonicalize()?;
    let destination = parent.join(name);
    let path = path_text(&destination)?;
    let volume = winsafe::GetVolumePathName(path_text(&parent)?).map_err(os_error)?;
    let mut flags = co::FILE_VOL::default();
    winsafe::GetVolumeInformation(Some(&volume), None, None, None, Some(&mut flags), None).map_err(os_error)?;
    if !flags.has(co::FILE_VOL::PERSISTENT_ACLS) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "this volume cannot protect private files with ACLs"));
    }

    let user = user_sid()?;
    let parsed: LocalBox<SecurityDescriptor> = format!("D:P(A;{inherit};FA;;;{user})").parse()?;
    let acl = parsed.dacl().ok_or_else(|| io::Error::other("Windows did not construct a private DACL"))?;
    let mut descriptor = winsafe::InitializeSecurityDescriptor().map_err(os_error)?;
    descriptor.Control = co::SE::DACL_PRESENT | co::SE::DACL_PROTECTED;
    // The two wrappers represent the same Win32 ACL. The parsed descriptor owns the ACL and
    // stays alive for the entire create call.
    descriptor.Dacl = std::ptr::from_ref(acl).cast_mut().cast();
    let mut attributes = SECURITY_ATTRIBUTES::default();
    attributes.set_lpSecurityDescriptor(Some(&mut descriptor));
    create(path, &attributes).map_err(os_error)
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    with_private_acl(path, "OICI", |path, attributes| winsafe::CreateDirectory(path, Some(attributes)))
}

/// Make an existing plain directory owner-only when owned by the current user, SYSTEM, or
/// Administrators (`PermissionDenied` otherwise), and when its DACL is absent, unprotected, or
/// contains any non-deny ACE for any other account: a protected DACL with one inheritable
/// full-control entry for the current user. Windows propagates the inherited entries to what is
/// already inside.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    const READ_CONTROL: u32 = 0x0002_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    const DIRECTORY_NO_FOLLOW: u32 = 0x0220_0000; // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    const SHARE_READ_WRITE: u32 = 0x0000_0003; // No FILE_SHARE_DELETE.

    let mut handle = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(DIRECTORY_NO_FOLLOW)
        .open(path)?;
    if !handle.metadata()?.file_type().is_dir() {
        return Err(io::Error::other("not a plain directory"));
    }
    let user = user_sid()?;
    if !needs_tightening(&handle, &user)? {
        return Ok(());
    }
    let private: LocalBox<SecurityDescriptor> = format!("D:P(A;OICI;FA;;;{user})").parse()?;
    SetSecurityInfo(
        &mut handle,
        SeObjectType::SE_FILE_OBJECT,
        SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
        None,
        None,
        private.dacl(),
        None,
    )
}

/// Let the current user into every directory of a tree that is about to be deleted and that another
/// trusted account made private: Chorus Home's service runs as SYSTEM, so its backups are closed to
/// the administrator who uninstalls it. Only directories that cannot be listed are changed, and
/// SYSTEM keeps its access. It works for the owner, which is Administrators for what a service makes.
///
/// By name, not by handle: `CreateFile` always asks for SYNCHRONIZE, which an owner without an entry
/// does not have. So the walk stays in directories a trusted account owns, where nobody else can put
/// a link in the place of a directory; it does not follow links and leaves other people's alone.
pub(crate) fn open_tree_for_delete(dir: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Ok(());
    }
    let user = user_sid()?;
    let owner = GetNamedSecurityInfo(dir.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Owner)?;
    if !is_trusted_sid(&trusted_sids(&user)?, owner.owner()) {
        return Ok(());
    }
    if std::fs::read_dir(dir).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied) {
        let open: LocalBox<SecurityDescriptor> = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})").parse()?;
        SetNamedSecurityInfo(
            dir.as_os_str(),
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
            None,
            None,
            open.dacl(),
            None,
        )?;
    }
    for entry in std::fs::read_dir(dir)? {
        open_tree_for_delete(&entry?.path())?;
    }
    Ok(())
}

fn trusted_sids(current_sid: &str) -> io::Result<[LocalBox<Sid>; 3]> {
    Ok([current_sid.parse()?, "SY".parse()?, "BA".parse()?])
}

fn is_trusted_sid(trusted: &[LocalBox<Sid>; 3], sid: Option<&Sid>) -> bool {
    trusted.iter().any(|known| sid == Some(known.as_ref()))
}

fn is_deny_ace(ace_type: AceType) -> bool {
    matches!(
        ace_type,
        AceType::ACCESS_DENIED_ACE_TYPE
            | AceType::ACCESS_DENIED_OBJECT_ACE_TYPE
            | AceType::ACCESS_DENIED_CALLBACK_ACE_TYPE
            | AceType::ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
    )
}

fn needs_tightening(handle: &File, current_sid: &str) -> io::Result<bool> {
    let security =
        GetSecurityInfo(handle, SeObjectType::SE_FILE_OBJECT, SecurityInformation::Owner | SecurityInformation::Dacl)?;
    inspect_private_dir_security(&security, current_sid)
}

fn inspect_private_dir_security(security: &SecurityDescriptor, current_sid: &str) -> io::Result<bool> {
    let trusted = trusted_sids(current_sid)?;
    if !is_trusted_sid(&trusted, security.owner()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the directory is not owned by a trusted account"));
    }
    // A missing DACL grants everyone everything.
    let Some(dacl) = security.dacl() else { return Ok(true) };
    // Without SE_DACL_PROTECTED, changes to an ancestor's ACL propagate down into this directory.
    let sddl = ConvertSecurityDescriptorToStringSecurityDescriptor(security, SecurityInformation::Dacl)?;
    let sddl = sddl.to_string_lossy();
    let protected =
        sddl.strip_prefix("D:").and_then(|rest| rest.split('(').next()).is_some_and(|flags| flags.contains('P'));
    if !protected {
        return Ok(true);
    }
    for index in 0..dacl.len() {
        let ace = dacl.get_ace(index).ok_or_else(|| io::Error::other("an ACL entry could not be read"))?;
        if !is_deny_ace(ace.ace_type()) && !is_trusted_sid(&trusted, ace.sid()) {
            return Ok(true);
        }
    }
    Ok(false)
}

const PRIVATE_SHARE_READ_WRITE: u32 = 3;
const PRIVATE_SHARE_DELETE: u32 = 4;

pub(crate) fn create_private_file(path: &Path) -> io::Result<File> {
    create_private_file_with_share(path, PRIVATE_SHARE_READ_WRITE | PRIVATE_SHARE_DELETE)
}

fn create_private_file_with_share(path: &Path, share: u32) -> io::Result<File> {
    let (canonical, guard) = with_private_acl(path, "", |path, attributes| {
        let (file, _) = HFILE::CreateFile(
            path,
            co::GENERIC::READ | co::GENERIC::WRITE,
            Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE),
            Some(attributes),
            co::DISPOSITION::CREATE_NEW,
            co::FILE_ATTRIBUTE::NORMAL,
            None,
            None,
            None,
        )?;
        Ok((path.to_string(), file))
    })?;
    // Reopen as `std::fs::File` while `guard` pins the entry (no FILE_SHARE_DELETE) so callers
    // receive a standard handle and the file already carries a protected owner-only DACL from
    // creation.
    let opened = OpenOptions::new().read(true).write(true).share_mode(share).custom_flags(0x0020_0000).open(&canonical);
    drop(guard);
    match opened {
        Ok(file) => Ok(file),
        Err(error) => {
            let _ = std::fs::remove_file(&canonical);
            Err(error)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows_permissions::Trustee;
    use windows_permissions::constants::AccessRights;

    pub(crate) fn set_dacl(path: &Path, sddl: &str) {
        let acl = sddl.parse::<LocalBox<SecurityDescriptor>>().unwrap();
        SetNamedSecurityInfo(
            path.as_os_str(),
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
            None,
            None,
            acl.dacl(),
            None,
        )
        .unwrap();
    }

    pub(crate) fn current_user_sid() -> String {
        user_sid().unwrap()
    }

    pub(crate) fn shared_parent() -> super::super::Tree {
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let parent = root.join(format!("private-acl-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&parent).unwrap();
        set_dacl(&parent, &format!("D:P(A;OICI;FA;;;{})(A;OICI;FR;;;AU)", user_sid().unwrap()));
        super::super::Tree(parent)
    }

    pub(crate) fn readable_by_authenticated_users(path: &Path) -> bool {
        let sid: LocalBox<Sid> = "AU".parse().unwrap();
        let trustees: Trustee = sid.as_ref().into();
        let sd =
            GetNamedSecurityInfo(path.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Dacl).unwrap();
        sd.dacl().unwrap().effective_rights(&trustees).unwrap().contains(AccessRights::Bit0)
    }

    #[test]
    fn a_private_file_cannot_be_created_inside_an_existing_files_alternate_stream() {
        let parent = shared_parent();
        let original = parent.0.join("existing");
        std::fs::write(&original, b"preserve the original file").unwrap();
        let alternate = parent.0.join("existing:age-key");
        let result = create_private_file(&alternate);
        assert!(result.is_err());
        assert!(!alternate.exists());
        assert_eq!(std::fs::read(&original).unwrap(), b"preserve the original file");
    }

    #[test]
    fn a_recovered_tree_is_private_at_creation_and_after_publication() {
        let parent = shared_parent();
        let scratch = parent.0.join("scratch");
        create_private_dir(&scratch).unwrap();
        let tree = scratch.join("tree");
        create_private_dir(&tree).unwrap();
        assert!(!readable_by_authenticated_users(&tree));
        let child = tree.join("snapshot");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("db"), b"fixture").unwrap();
        let destination = parent.0.join("published");
        winsafe::MoveFileEx(tree.to_str().unwrap(), destination.to_str(), co::MOVEFILE::default()).unwrap();
        assert!(!readable_by_authenticated_users(&destination));
        assert!(!readable_by_authenticated_users(&destination.join("snapshot/db")));
    }

    #[test]
    fn create_private_file_sets_private_acl_even_under_readable_parent() {
        let parent = shared_parent();
        assert!(readable_by_authenticated_users(&parent.0));
        let path = parent.0.join("private.db");
        let _file = super::super::create_private_file(&path).unwrap();
        assert!(!readable_by_authenticated_users(&path));
    }

    #[test]
    fn ensure_private_dir_tightens_non_read_unprotected_and_inherit_only_acls_and_refuses_junctions() {
        let parent = shared_parent();
        let user = current_user_sid();

        // Unprotected DACL inheriting from `shared_parent` must gain SE_DACL_PROTECTED and drop AU.
        let unprotected = parent.0.join("unprotected");
        std::fs::create_dir(&unprotected).unwrap();
        assert!(readable_by_authenticated_users(&unprotected));
        ensure_private_dir(&unprotected).unwrap();
        assert!(!readable_by_authenticated_users(&unprotected));

        // Non-read ACEs (WRITE_DAC / FILE_ADD_FILE) for an untrusted SID must be tightened too.
        for sddl in [
            format!("D:P(A;OICI;FA;;;{user})(A;;WD;;;AU)"),
            format!("D:P(A;OICI;FA;;;{user})(A;;0x2;;;AU)"),
            format!("D:P(A;OICI;FA;;;{user})(A;OIIO;FR;;;AU)"),
        ] {
            let dir = parent.0.join("dir");
            std::fs::create_dir_all(&dir).unwrap();
            set_dacl(&dir, &sddl);
            ensure_private_dir(&dir).unwrap();
            let sddl_after =
                GetNamedSecurityInfo(dir.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Dacl)
                    .unwrap()
                    .as_sddl()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
            assert!(!sddl_after.contains("AU"), "AU ACE survived tightening for {sddl}: {sddl_after}");
            assert!(
                sddl_after.strip_prefix("D:").and_then(|r| r.split('(').next()).is_some_and(|f| f.contains('P')),
                "DACL must be protected: {sddl_after}"
            );
            std::fs::remove_dir(&dir).unwrap();
        }

        // A directory junction is a name surrogate and must be rejected without touching its target.
        let target_dir = parent.0.join("target-dir");
        std::fs::create_dir(&target_dir).unwrap();
        let junction = parent.0.join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target_dir)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J failed");
        assert!(ensure_private_dir(&junction).is_err());
        assert!(readable_by_authenticated_users(&target_dir), "junction target was not touched");
    }

    #[cfg(windows)]
    #[test]
    fn ensure_private_dir_refuses_an_untrusted_owner() {
        let user = current_user_sid();
        let untrusted = format!("O:BUD:P(A;OICI;FA;;;{user})").parse::<LocalBox<SecurityDescriptor>>().unwrap();
        let err = inspect_private_dir_security(&untrusted, &user).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let untrusted_with_open_dacl = "O:BUD:(A;OICI;FA;;;AU)".parse::<LocalBox<SecurityDescriptor>>().unwrap();
        let err = inspect_private_dir_security(&untrusted_with_open_dacl, &user).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let missing_owner = format!("D:P(A;OICI;FA;;;{user})").parse::<LocalBox<SecurityDescriptor>>().unwrap();
        let err = inspect_private_dir_security(&missing_owner, &user).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        for owner in ["SY", "BA", user.as_str()] {
            let trusted = format!("O:{owner}D:P(A;OICI;FA;;;{user})").parse::<LocalBox<SecurityDescriptor>>().unwrap();
            assert!(
                !inspect_private_dir_security(&trusted, &user).unwrap(),
                "owner {owner} with owner-only protected DACL should not need tightening"
            );
        }

        let unprotected_trusted =
            format!("O:SYD:(A;OICI;FA;;;{user})").parse::<LocalBox<SecurityDescriptor>>().unwrap();
        assert!(inspect_private_dir_security(&unprotected_trusted, &user).unwrap());
    }
}
