//! Where the processes of pages run: in an AppContainer, as apps from Microsoft's store do. Whoever
//! takes over a page's process through a mistake in WebKit finds no files of the user there, no
//! network and no other programs. Patch `0027` has WebKit start them in it; here is what it needs.
use std::ffi::{OsStr, OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP,
    TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath};
use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, FreeSid, GetAce, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT};
use windows_sys::Win32::System::Com::CoTaskMemFree;

/// The container's name for Windows, one for all pages of this user. The uninstaller deletes it.
const NAME: &str = "R3DBrowser.Page";
/// `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`: to read, and to load as a program's code.
const READ: u32 = 0x0012_00a9;
/// `ACCESS_ALLOWED_ACE_TYPE`.
const ALLOWED: u8 = 0;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn text(zero_terminated: *const u16) -> OsString {
    // SAFETY: Windows gave it, with a zero at its end.
    let length = (0..).take_while(|&at| unsafe { *zero_terminated.add(at) } != 0).count();
    OsString::from_wide(unsafe { std::slice::from_raw_parts(zero_terminated, length) })
}

/// The container, as Windows knows it.
struct Sid(PSID);

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: from `CreateAppContainerProfile` or `DeriveAppContainerSidFromAppContainerName`.
        unsafe { FreeSid(self.0) };
    }
}

impl Sid {
    /// Makes the container, or finds the one from before.
    fn find() -> Result<Self, String> {
        let (name, about) = (wide(NAME), wide("Pages shown by R3DBrowser"));
        let mut sid = null_mut();
        // SAFETY: the texts end with a zero, and `sid` is there for the answer.
        let made = unsafe { CreateAppContainerProfile(name.as_ptr(), name.as_ptr(), about.as_ptr(), null(), 0, &mut sid) };
        // As HRESULT_FROM_WIN32 has it.
        if made == (0x8007_0000 | ERROR_ALREADY_EXISTS) as i32 {
            // SAFETY: as above.
            let found = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
            return if found < 0 { Err(format!("Its container is not to be found: {found:#010x}")) } else { Ok(Self(sid)) };
        }
        if made < 0 { Err(format!("Windows makes no container: {made:#010x}")) } else { Ok(Self(sid)) }
    }

    fn text(&self) -> Result<OsString, String> {
        let mut out = null_mut();
        // SAFETY: a valid identifier. What comes back is freed below.
        if unsafe { ConvertSidToStringSidW(self.0, &mut out) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let found = text(out);
        unsafe { LocalFree(out as HLOCAL) };
        Ok(found)
    }

    /// Whether a list of rights lets it read, below the folder too.
    fn reads(&self, rights: *const ACL) -> bool {
        if rights.is_null() {
            return false;
        }
        // SAFETY: Windows gave the list. An entry that allows has the identifier after its mask.
        (0..unsafe { (*rights).AceCount }).any(|at| unsafe {
            let mut entry: *mut c_void = null_mut();
            if GetAce(rights, at.into(), &mut entry) == 0 {
                return false;
            }
            let header = &*entry.cast::<ACE_HEADER>();
            if header.AceType != ALLOWED || u32::from(header.AceFlags) & SUB_CONTAINERS_AND_OBJECTS_INHERIT != SUB_CONTAINERS_AND_OBJECTS_INHERIT {
                return false;
            }
            let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
            (*allowed).Mask & READ == READ && EqualSid((&raw mut (*allowed).SidStart).cast(), self.0) != 0
        })
    }

    /// Lets it read a folder and what is in it. Windows writes that down with every file, so only
    /// where it is not so yet; what comes into the folder later has it from there.
    fn let_read(&self, folder: &Path) -> Result<(), String> {
        let path = wide(folder);
        let failed = |code: u32| Err(format!("{}: {}", folder.display(), std::io::Error::from_raw_os_error(code as i32)));
        let (mut rights, mut descriptor) = (null_mut(), null_mut());
        // SAFETY: `rights` points into `descriptor`, which is freed when both are done with.
        unsafe {
            let code = GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut rights, null_mut(), &mut descriptor);
            if code != ERROR_SUCCESS {
                return failed(code);
            }
            let mut code = ERROR_SUCCESS;
            if !self.reads(rights) {
                let mut access: EXPLICIT_ACCESS_W = std::mem::zeroed();
                access.grfAccessPermissions = READ;
                access.grfAccessMode = GRANT_ACCESS;
                access.grfInheritance = SUB_CONTAINERS_AND_OBJECTS_INHERIT;
                access.Trustee = TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP, ptstrName: self.0.cast(), ..std::mem::zeroed() };
                let mut more = null_mut();
                code = SetEntriesInAclW(1, &access, rights, &mut more);
                if code == ERROR_SUCCESS {
                    code = SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), more, null());
                    LocalFree(more as HLOCAL);
                }
            }
            LocalFree(descriptor as HLOCAL);
            if code == ERROR_SUCCESS { Ok(()) } else { failed(code) }
        }
    }
}

/// A container that is ready.
pub struct Container {
    /// Its identifier, for WebKit.
    pub id: String,
    /// The one folder in which what runs there may write.
    pub folder: PathBuf,
}

/// Makes the container ready for programs and libraries from these folders.
pub fn prepare(folders: &[&Path]) -> Result<Container, String> {
    let sid = Sid::find()?;
    for folder in folders {
        sid.let_read(folder)?;
    }
    let id = sid.text()?;
    let mut path = null_mut();
    // SAFETY: the text ends with a zero. The path is freed below.
    let found = unsafe { GetAppContainerFolderPath(wide(&id).as_ptr(), &mut path) };
    if found < 0 {
        return Err(format!("Its container has no folder: {found:#010x}"));
    }
    let folder = PathBuf::from(text(path));
    unsafe { CoTaskMemFree(path.cast()) };
    Ok(Container { id: id.to_string_lossy().into_owned(), folder })
}

/// Does as somebody would who has taken over the process of a page: with its rights, tries to read
/// and to write a file, and to open this process. Returns what worked.
#[cfg(test)]
pub fn trespass(process: u32, file: &Path) -> Vec<&'static str> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, GetTokenInformation, ImpersonateLoggedOnUser, RevertToSelf, SecurityImpersonation, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_QUERY, TokenCapabilities, TokenImpersonation, TokenIsAppContainer,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION};
    // A thread of its own: nothing else is to have these rights for a while.
    std::thread::scope(|scope| {
        let work = || {
            let mut worked = vec![];
            // SAFETY: every handle is one that Windows gave, and is closed at the end.
            unsafe {
                let page = OpenProcess(PROCESS_QUERY_INFORMATION, 0, process);
                let (mut token, mut own): (HANDLE, HANDLE) = (null_mut(), null_mut());
                assert!(OpenProcessToken(page, TOKEN_DUPLICATE | TOKEN_QUERY, &mut token) != 0, "{}", std::io::Error::last_os_error());
                let (mut answer, mut length) = ([0u32; 256], 0);
                assert!(GetTokenInformation(token, TokenIsAppContainer, answer.as_mut_ptr().cast(), 4, &mut length) != 0);
                if answer[0] == 0 {
                    worked.push("to be outside of a container");
                }
                assert!(GetTokenInformation(token, TokenCapabilities, answer.as_mut_ptr().cast(), 1024, &mut length) != 0);
                if answer[0] != 0 {
                    worked.push("to have a capability, such as the network");
                }
                assert!(DuplicateTokenEx(token, TOKEN_ALL_ACCESS, null(), SecurityImpersonation, TokenImpersonation, &mut own) != 0);
                assert!(ImpersonateLoggedOnUser(own) != 0, "{}", std::io::Error::last_os_error());
                if std::fs::read(file).is_ok() {
                    worked.push("to read a file");
                }
                if std::fs::write(file.with_extension("made"), "mine").is_ok() {
                    worked.push("to write a file");
                }
                let browser = OpenProcess(PROCESS_DUP_HANDLE, 0, GetCurrentProcessId());
                if !browser.is_null() {
                    worked.push("to open the browser");
                    CloseHandle(browser);
                }
                assert!(RevertToSelf() != 0);
                for handle in [page, token, own] {
                    CloseHandle(handle);
                }
            }
            worked
        };
        scope.spawn(work).join().unwrap()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// usage: cargo test -- --ignored the_container_reads_what_it_is_given
    /// Leaves the container behind, as the browser does.
    #[test]
    #[ignore]
    fn the_container_reads_what_it_is_given() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("lib")).unwrap();
        std::fs::write(folder.path().join("lib").join("old.dll"), "old").unwrap();
        let sid = Sid::find().unwrap();
        let reads = |path: &Path| {
            let (mut rights, mut descriptor) = (null_mut(), null_mut());
            unsafe {
                assert_eq!(GetNamedSecurityInfoW(wide(path).as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut rights, null_mut(), &mut descriptor), ERROR_SUCCESS);
                let entries = (0..(*rights).AceCount).filter(|at| {
                    let mut entry: *mut c_void = null_mut();
                    GetAce(rights, (*at).into(), &mut entry);
                    let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
                    (*allowed).Header.AceType == ALLOWED && (*allowed).Mask & READ == READ && EqualSid((&raw mut (*allowed).SidStart).cast(), sid.0) != 0
                });
                let count = entries.count();
                LocalFree(descriptor as HLOCAL);
                count
            }
        };
        assert_eq!(reads(folder.path()), 0);
        let first = prepare(&[folder.path()]).unwrap();
        // Once, and also for what was there and for what comes.
        let again = prepare(&[folder.path()]).unwrap();
        std::fs::write(folder.path().join("lib").join("new.dll"), "new").unwrap();
        for path in ["", "lib", "lib/old.dll", "lib/new.dll"] {
            assert_eq!(reads(&folder.path().join(path)), 1, "{path}");
        }
        assert!(first.id.starts_with("S-1-15-2-") && first.id == again.id, "{}", first.id);
        assert!(first.folder.is_dir(), "{}", first.folder.display());
        println!("the_container_reads_what_it_is_given passed: {}", first.folder.display());
    }
}
