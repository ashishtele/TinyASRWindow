use super::{WinError, WinResult, SAMPLE_RATE};
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{size_of, ManuallyDrop},
    ptr,
    sync::mpsc,
    time::Duration,
};
use windows::{
    core::{imp::RefCount, IUnknown, IUnknown_Vtbl, Interface, Owned, GUID, HRESULT, PWSTR},
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{
            ERROR_NO_MORE_FILES, E_FAIL, E_NOINTERFACE, E_POINTER, FILETIME, HANDLE, S_OK,
            WAIT_EVENT, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Media::Audio::{
            ActivateAudioInterfaceAsync, IActivateAudioInterfaceCompletionHandler,
            IActivateAudioInterfaceCompletionHandler_Vtbl, IAudioClient, AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVE_FORMAT_PCM,
        },
        System::{
            Com::{IAgileObject, StructuredStorage::PROPVARIANT, BLOB},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::{GetSystemTimePreciseAsFileTime, OSVERSIONINFOW},
            Threading::{
                CreateEventW, GetCurrentProcessId, GetProcessTimes, OpenProcess,
                QueryFullProcessImageNameW, WaitForMultipleObjects, WaitForSingleObject,
                PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            },
            Variant::VT_BLOB,
        },
    },
};

// The virtual device has no endpoint mix format. Request the ASR rate directly.
pub(super) const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_PCM as u16,
    nChannels: 1,
    nSamplesPerSec: SAMPLE_RATE,
    nAvgBytesPerSec: SAMPLE_RATE * 2,
    nBlockAlign: 2,
    wBitsPerSample: 16,
    cbSize: 0,
};

fn fail(message: &str) -> WinError {
    WinError::new(E_FAIL, message)
}

fn is_teams(name: &[u16]) -> bool {
    if name.len() != "teams.exe".len() && name.len() != "ms-teams.exe".len() {
        return false;
    }
    let name = String::from_utf16_lossy(name);
    name.eq_ignore_ascii_case("ms-teams.exe") || name.eq_ignore_ascii_case("teams.exe")
}

unsafe fn session(pid: u32) -> WinResult<u32> {
    let mut id = 0;
    ProcessIdToSessionId(pid, &mut id)?;
    Ok(id)
}

// Walk through non-Teams intermediates (e.g. WebView2), but never target them.
fn select_root(parents: &HashMap<u32, u32>, candidates: &[u32]) -> WinResult<u32> {
    let mut selected = None;
    for &pid in candidates {
        let (mut root, mut next) = (pid, pid);
        let mut left = parents.len();
        while let Some(&parent) = parents.get(&next) {
            if left == 0 {
                return Err(fail("Inconsistent Teams process tree. Restart Teams."));
            }
            left -= 1;
            if candidates.contains(&parent) {
                root = parent;
            }
            next = parent;
        }
        if selected.replace(root).is_some_and(|other| other != root) {
            return Err(fail("Multiple Teams instances found. Close all but one."));
        }
    }
    selected.ok_or_else(|| fail("Open the Teams desktop app in this Windows session."))
}

unsafe fn find_root() -> WinResult<u32> {
    let current = session(GetCurrentProcessId())?;
    let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = HashMap::new();
    let mut candidates = Vec::new();
    Process32FirstW(*snapshot, &mut entry)?;
    loop {
        let pid = entry.th32ProcessID;
        if pid != 0 {
            parents.insert(pid, entry.th32ParentProcessID);
            let name = entry
                .szExeFile
                .split(|&c| c == 0)
                .next()
                .unwrap_or_default();
            if is_teams(name) && session(pid)? == current {
                candidates.push(pid);
            }
        }
        match Process32NextW(*snapshot, &mut entry) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(e) => return Err(e),
        }
    }
    select_root(&parents, &candidates)
}

fn check_wait(status: WAIT_EVENT) -> WinResult<()> {
    match status {
        WAIT_OBJECT_0 => Err(fail("Teams exited or restarted. Start capture again.")),
        WAIT_TIMEOUT => Ok(()),
        WAIT_FAILED => Err(WinError::from_thread()),
        _ => Err(fail("Cannot monitor the Teams process.")),
    }
}

fn verify_process(image: &[u16], created: FILETIME, before: FILETIME) -> WinResult<()> {
    let time = |t: FILETIME| (t.dwHighDateTime, t.dwLowDateTime);
    let name = image
        .rsplit(|&c| c == b'\\' as u16)
        .next()
        .unwrap_or_default();
    if time(created) > time(before) || !is_teams(name) {
        return Err(fail("Teams changed during discovery. Start capture again."));
    }
    Ok(())
}

fn activated_client(status: HRESULT, interface: Option<IUnknown>) -> WinResult<IAudioClient> {
    status.ok()?;
    interface
        .ok_or_else(|| fail("No Teams audio client returned."))?
        .cast()
}

pub(super) struct Target {
    pid: u32,
    process: Owned<HANDLE>,
    audio: Owned<HANDLE>,
}

impl Target {
    pub(super) unsafe fn find() -> WinResult<Self> {
        let mut os = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        RtlGetVersion(&mut os).ok()?;
        if os.dwBuildNumber < 20348 {
            return Err(fail(
                "Process loopback requires Windows build 20348 or later.",
            ));
        }
        let before = GetSystemTimePreciseAsFileTime();
        let pid = find_root()?;
        let process = Owned::new(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )?);
        // Reject PID reuse between the snapshot and OpenProcess. Keep the original
        // process handle throughout capture; never reselect a replacement by name.
        let mut created = FILETIME::default();
        GetProcessTimes(
            *process,
            &mut created,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        )?;
        let mut image = vec![0u16; 32768];
        let mut len = image.len() as u32;
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(image.as_mut_ptr()),
            &mut len,
        )?;
        verify_process(&image[..len as usize], created, before)?;
        let audio = Owned::new(CreateEventW(None, false, false, None)?);
        Ok(Self {
            pid,
            process,
            audio,
        })
    }

    pub(super) unsafe fn check_alive(&self) -> WinResult<()> {
        check_wait(WaitForSingleObject(*self.process, 0))
    }

    pub(super) unsafe fn wait_for_audio(&self) -> WinResult<()> {
        // Process exit wins over audio readiness, even when both are signaled.
        match WaitForMultipleObjects(&[*self.process, *self.audio], false, 25) {
            WAIT_EVENT(1) => Ok(()),
            status => check_wait(status),
        }
    }

    pub(super) unsafe fn activate(&self) -> WinResult<IAudioClient> {
        self.check_alive()?;
        let (handler, params, done) = Completion::create(self.pid);
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(params),
            &handler,
        )?;
        done.recv_timeout(Duration::from_secs(5))
            .map_err(|_| fail("Timed out activating Teams process loopback."))?;
        self.check_alive()?;
        let (mut status, mut interface) = (E_FAIL, None);
        operation.GetActivateResult(&mut status, &mut interface)?;
        let client = activated_client(status, interface)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            0,
            0,
            &FORMAT,
            None,
        )?;
        client.SetEventHandle(*self.audio)?;
        Ok(client)
    }
}

// Windows retains this agile COM object until completion, even after a timeout.
// Only a notification crosses threads; the worker owns and queries the operation.
#[repr(C)]
struct Completion {
    vtable: &'static IActivateAudioInterfaceCompletionHandler_Vtbl,
    refs: RefCount,
    done: mpsc::Sender<()>,
    params: AUDIOCLIENT_ACTIVATION_PARAMS,
    // VT_BLOB borrows params; PropVariantClear would incorrectly free it.
    variant: ManuallyDrop<PROPVARIANT>,
}

impl Completion {
    const VTABLE: IActivateAudioInterfaceCompletionHandler_Vtbl =
        IActivateAudioInterfaceCompletionHandler_Vtbl {
            base__: IUnknown_Vtbl {
                QueryInterface: Self::query,
                AddRef: Self::add_ref,
                Release: Self::release,
            },
            ActivateCompleted: Self::completed,
        };

    unsafe fn create(
        pid: u32,
    ) -> (
        IActivateAudioInterfaceCompletionHandler,
        *const PROPVARIANT,
        mpsc::Receiver<()>,
    ) {
        let (done, rx) = mpsc::channel();
        let mut callback = Box::new(Self {
            vtable: &Self::VTABLE,
            refs: RefCount::new(1),
            done,
            params: AUDIOCLIENT_ACTIVATION_PARAMS::default(),
            variant: ManuallyDrop::new(PROPVARIANT::default()),
        });
        callback.params.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
        callback.params.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
            TargetProcessId: pid,
            ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
        };
        let callback = Box::into_raw(callback);
        let handler = IActivateAudioInterfaceCompletionHandler::from_raw(callback.cast());
        let variant = &mut *(*callback).variant;
        let value = &mut *variant.Anonymous.Anonymous;
        value.vt = VT_BLOB;
        value.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: ptr::addr_of_mut!((*callback).params).cast(),
        };
        (handler, variant, rx)
    }

    unsafe extern "system" fn query(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        if *iid == IUnknown::IID
            || *iid == IAgileObject::IID
            || *iid == IActivateAudioInterfaceCompletionHandler::IID
        {
            Self::add_ref(this);
            *out = this;
            S_OK
        } else {
            *out = ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        (*this.cast::<Self>()).refs.add_ref()
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        let this = this.cast::<Self>();
        let count = (*this).refs.release();
        if count == 0 {
            drop(Box::from_raw(this));
        }
        count
    }

    unsafe extern "system" fn completed(this: *mut c_void, _: *mut c_void) -> HRESULT {
        let _ = (*this.cast::<Self>()).done.send(());
        S_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn desktop_names_are_exact_and_case_insensitive() {
        assert!(is_teams(&wide("MS-Teams.exe")));
        assert!(is_teams(&wide("Teams.EXE")));
        for other in [
            "msedge.exe",
            "msedgewebview2.exe",
            "Teams2.exe",
            "not-teams.exe",
        ] {
            assert!(!is_teams(&wide(other)));
        }
    }

    #[test]
    fn root_is_the_highest_matching_ancestor_not_the_launcher_or_helper() {
        let parents = HashMap::from([(20, 10), (30, 20), (40, 30), (50, 20), (60, 10)]);
        assert_eq!(select_root(&parents, &[40, 50, 20]).unwrap(), 20);
        assert!(select_root(&parents, &[40, 20, 60]).is_err());
        assert!(select_root(&parents, &[]).is_err());
        assert!(select_root(&HashMap::from([(1, 2), (2, 1)]), &[1]).is_err());
    }

    #[test]
    fn reject_reused_pid_changed_image_and_process_exit() {
        let before = FILETIME {
            dwLowDateTime: 10,
            ..Default::default()
        };
        let later = FILETIME {
            dwLowDateTime: 11,
            ..Default::default()
        };
        let teams = wide(r"C:\Apps\ms-teams.exe");
        assert!(verify_process(&teams, before, later).is_ok());
        assert!(verify_process(&teams, later, before).is_err());
        assert!(verify_process(&wide(r"C:\Apps\chrome.exe"), before, later).is_err());
        assert!(check_wait(WAIT_TIMEOUT).is_ok());
        assert!(check_wait(WAIT_OBJECT_0).is_err());
        assert!(check_wait(WAIT_EVENT(42)).is_err());
    }

    #[test]
    fn activation_request_survives_timeout_and_explicitly_includes_only_the_tree() {
        unsafe {
            let (handler, variant, done) = Completion::create(123);
            let retained = handler.cast::<IAgileObject>().unwrap();
            assert_eq!(
                done.recv_timeout(Duration::ZERO),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            drop(handler);
            drop(done);
            let value = &*(*variant).Anonymous.Anonymous;
            assert_eq!(value.vt, VT_BLOB);
            let blob = value.Anonymous.blob;
            assert_eq!(
                blob.cbSize as usize,
                size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>()
            );
            let params = &*blob.pBlobData.cast::<AUDIOCLIENT_ACTIVATION_PARAMS>();
            assert_eq!(
                params.ActivationType,
                AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK
            );
            let loopback = params.Anonymous.ProcessLoopbackParams;
            assert_eq!(loopback.TargetProcessId, 123);
            assert_eq!(
                loopback.ProcessLoopbackMode,
                PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
            );
            let late = retained
                .cast::<IActivateAudioInterfaceCompletionHandler>()
                .unwrap();
            late.ActivateCompleted(None).unwrap();
        }
    }

    #[test]
    fn completion_does_not_imply_success_or_an_audio_client() {
        let (handler, _, done) = unsafe { Completion::create(123) };
        unsafe { handler.ActivateCompleted(None).unwrap() };
        done.try_recv().unwrap();
        assert_eq!(
            activated_client(E_POINTER, None).unwrap_err().code(),
            E_POINTER
        );
        assert!(activated_client(S_OK, None).is_err());
        assert_eq!(
            activated_client(S_OK, Some(handler.into()))
                .unwrap_err()
                .code(),
            E_NOINTERFACE
        );
    }
}
