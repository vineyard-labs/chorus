use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use windows_permissions::constants::{AccessRights, AceFlags, AceType, SeObjectType, SecurityInformation};
use windows_permissions::wrappers::{GetNamedSecurityInfo, GetSecurityInfo, SetNamedSecurityInfo};
use windows_permissions::{LocalBox, SecurityDescriptor, Sid};
use winsafe::{HACCESSTOKEN, HFILE, SECURITY_ATTRIBUTES, TokenInfo, co, guard::CloseHandleGuard};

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

/// Make an existing plain directory owner-only when an account other than the current user,
/// SYSTEM or Administrators can read it: a protected DACL with one inheritable full-control entry
/// for the current user. Windows propagates the inherited entries to what is already inside.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x0400 != 0 {
        return Err(io::Error::other("not a plain directory"));
    }
    if !readable_by_others(path)? {
        return Ok(());
    }
    let private: LocalBox<SecurityDescriptor> = format!("D:P(A;OICI;FA;;;{})", user_sid()?).parse()?;
    SetNamedSecurityInfo(
        path.as_os_str(),
        SeObjectType::SE_FILE_OBJECT,
        SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
        None,
        None,
        private.dacl(),
        None,
    )
}

fn readable_by_others(path: &Path) -> io::Result<bool> {
    let security = GetNamedSecurityInfo(path.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Dacl)?;
    // A missing DACL grants everyone everything.
    let Some(dacl) = security.dacl() else { return Ok(true) };
    let current: LocalBox<Sid> = user_sid()?.parse()?;
    let system: LocalBox<Sid> = "SY".parse()?;
    let admins: LocalBox<Sid> = "BA".parse()?;
    let reads = AccessRights::Bit0 | AccessRights::GenericRead | AccessRights::GenericAll;
    for index in 0..dacl.len() {
        let ace = dacl.get_ace(index).ok_or_else(|| io::Error::other("an ACL entry could not be read"))?;
        let deny = matches!(
            ace.ace_type(),
            AceType::ACCESS_DENIED_ACE_TYPE
                | AceType::ACCESS_DENIED_OBJECT_ACE_TYPE
                | AceType::ACCESS_DENIED_CALLBACK_ACE_TYPE
                | AceType::ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
        );
        let trusted =
            [current.as_ref(), system.as_ref(), admins.as_ref()].into_iter().any(|known| ace.sid() == Some(known));
        if !deny && !trusted && !ace.flags().contains(AceFlags::InheritOnly) && ace.mask().intersects(reads) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn create_identity(path: &Path) -> io::Result<CloseHandleGuard<HFILE>> {
    with_private_acl(path, "", |path, attributes| {
        let (file, _) = HFILE::CreateFile(
            path,
            co::GENERIC::WRITE,
            None,
            Some(attributes),
            co::DISPOSITION::CREATE_NEW,
            co::FILE_ATTRIBUTE::NORMAL,
            Some(co::FILE_FLAG::WRITE_THROUGH),
            None,
            None,
        )?;
        Ok(file)
    })
}

pub(crate) fn write_identity(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let handle = create_identity(path)?;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let written = handle.WriteFile(remaining).map_err(os_error)? as usize;
        if written == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "the identity file could not be written"));
        }
        remaining = &remaining[written..];
    }
    Ok(())
}

/// Pin canonical ancestors against renames for all subsequent path-based operations. The
/// destination parent may be readable by others. Its ACL must prevent other accounts from
/// deleting children even when a child's own protected ACL gives them no access.
pub(super) fn pin_restore_parent(path: &Path) -> io::Result<(File, Vec<File>)> {
    const READ_CONTROL: u32 = 0x0002_0000;
    const LIST_DIRECTORY: u32 = 0x0000_0001;
    const DIRECTORY_NO_FOLLOW: u32 = 0x0220_0000;
    const SHARE_READ_WRITE: u32 = 0x0000_0003; // No FILE_SHARE_DELETE.
    let mut paths: Vec<_> = path.ancestors().collect();
    paths.reverse();
    let mut handles = Vec::with_capacity(paths.len());
    for ancestor in paths {
        let access = LIST_DIRECTORY | if ancestor == path { READ_CONTROL } else { 0 };
        let handle = OpenOptions::new()
            .access_mode(access)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(DIRECTORY_NO_FOLLOW)
            .open(ancestor)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::other("a restore ancestor is a reparse point or is not a directory"));
        }
        handles.push(handle);
    }
    let parent = handles.pop().ok_or_else(|| io::Error::other("the restore destination has no parent"))?;
    check_parent_acl(&parent)?;
    Ok((parent, handles))
}

fn check_parent_acl(parent: &File) -> io::Result<()> {
    let security =
        GetSecurityInfo(parent, SeObjectType::SE_FILE_OBJECT, SecurityInformation::Owner | SecurityInformation::Dacl)?;
    let current: LocalBox<Sid> = user_sid()?.parse()?;
    let system: LocalBox<Sid> = "SY".parse()?;
    let admins: LocalBox<Sid> = "BA".parse()?;
    let trusted = |sid: Option<&Sid>| {
        [current.as_ref(), system.as_ref(), admins.as_ref()].into_iter().any(|known| sid == Some(known))
    };
    let unsafe_parent = || {
        io::Error::new(io::ErrorKind::PermissionDenied, "the restore destination must have a trusted parent directory")
    };
    if !trusted(security.owner()) {
        return Err(unsafe_parent());
    }
    let dacl = security.dacl().ok_or_else(unsafe_parent)?;
    let changes_children =
        AccessRights::Bit6 | AccessRights::GenericAll | AccessRights::WriteDac | AccessRights::WriteOwner;
    for index in 0..dacl.len() {
        let ace = dacl.get_ace(index).ok_or_else(unsafe_parent)?;
        let deny = matches!(
            ace.ace_type(),
            AceType::ACCESS_DENIED_ACE_TYPE
                | AceType::ACCESS_DENIED_OBJECT_ACE_TYPE
                | AceType::ACCESS_DENIED_CALLBACK_ACE_TYPE
                | AceType::ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
        );
        if !deny
            && !ace.flags().contains(AceFlags::InheritOnly)
            && ace.mask().intersects(changes_children)
            && !trusted(ace.sid())
        {
            return Err(unsafe_parent());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows_permissions::Trustee;

    pub(crate) fn shared_parent() -> super::super::Tree {
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let parent = root.join(format!("private-acl-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&parent).unwrap();
        let acl = format!("D:P(A;OICI;FA;;;{})(A;OICI;FR;;;AU)", user_sid().unwrap())
            .parse::<LocalBox<SecurityDescriptor>>()
            .unwrap();
        SetNamedSecurityInfo(
            parent.as_os_str(),
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
            None,
            None,
            acl.dacl(),
            None,
        )
        .unwrap();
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
    fn a_restore_parent_cannot_be_renamed_while_it_is_pinned() {
        let parent = shared_parent();
        let path = parent.0.canonicalize().unwrap();
        let moved = path.with_extension("moved");
        let handles = pin_restore_parent(&path).unwrap();
        assert!(std::fs::rename(&path, &moved).is_err());
        drop(handles);
        assert!(path.is_dir());
    }

    #[test]
    fn an_identity_cannot_be_created_inside_an_existing_files_alternate_stream() {
        let parent = shared_parent();
        let original = parent.0.join("existing");
        std::fs::write(&original, b"preserve the original file").unwrap();
        let alternate = parent.0.join("existing:age-key");
        let result = write_identity(&alternate, b"fixture");
        assert!(result.is_err());
        assert!(!alternate.exists());
        assert_eq!(std::fs::read(&original).unwrap(), b"preserve the original file");
    }

    #[test]
    fn an_identity_has_private_access_before_the_first_write() {
        let parent = shared_parent();
        assert!(readable_by_authenticated_users(&parent.0));
        let path = parent.0.join("identity");
        let handle = create_identity(&path).unwrap();
        assert!(!readable_by_authenticated_users(&path));
        drop(handle);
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
}
