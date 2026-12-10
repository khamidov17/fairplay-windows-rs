use crate::asset_stream::{VerifiedFile, stream};
use fp_core::app_assets::{self, Manifest};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::WebResourceRequestedEventHandler;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows::core::{HSTRING, PWSTR, Result, w};

const MANIFEST: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/app-assets/manifest.json"
));
pub fn embedded_manifest_sha256() -> &'static str {
    env!("FAIRPLAY_ASSET_MANIFEST_SHA256")
}

const MAX_PENDING: usize = 32;
const WORKERS: usize = 2;
type Event = Rc<dyn Fn(&str, &str)>;

thread_local! { static SERVERS: RefCell<Vec<Weak<AssetServer>>> = const { RefCell::new(Vec::new()) }; }

struct Pending {
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    path: String,
    head: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        unsafe {
            let _ = self.deferral.Complete();
        }
    }
}
struct Job {
    id: u64,
    path: String,
    hash: String,
}

pub(crate) struct AssetServer {
    environment: ICoreWebView2Environment,
    root: PathBuf,
    manifest: Option<Manifest>,
    pending: RefCell<BTreeMap<u64, Pending>>,
    jobs: RefCell<VecDeque<Job>>,
    active: Cell<usize>,
    next: Cell<u64>,
    closed: Arc<AtomicBool>,
    sent: Sender<(u64, Option<VerifiedFile>)>,
    received: Receiver<(u64, Option<VerifiedFile>)>,
    bad: RefCell<BTreeSet<String>>,
    event: Event,
}

impl AssetServer {
    pub(crate) fn register(
        web: &ICoreWebView2,
        environment: &ICoreWebView2Environment,
        event: Event,
    ) -> Result<Rc<Self>> {
        let root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.join("app-assets")))
            .unwrap_or_default();
        Self::register_at(web, environment, root, MANIFEST, event)
    }
    pub(crate) fn register_at(
        web: &ICoreWebView2,
        environment: &ICoreWebView2Environment,
        root: PathBuf,
        bytes: &[u8],
        event: Event,
    ) -> Result<Rc<Self>> {
        let mut manifest = app_assets::parse(bytes);
        if manifest
            .as_ref()
            .is_some_and(|m| m.files.keys().any(|path| !root.join(path).is_file()))
        {
            if let Some(m) = &manifest {
                event("client_assets_missing", &m.version);
            }
            manifest = None;
        }
        let (sent, received) = mpsc::channel();
        let server = Rc::new(Self {
            environment: environment.clone(),
            root,
            manifest,
            pending: RefCell::new(BTreeMap::new()),
            jobs: RefCell::new(VecDeque::new()),
            active: Cell::new(0),
            next: Cell::new(1),
            closed: Arc::new(AtomicBool::new(false)),
            sent,
            received,
            bad: RefCell::new(BTreeSet::new()),
            event,
        });
        unsafe {
            web.AddWebResourceRequestedFilter(
                w!("*://fairplay-assets.example*/*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            )?;
            let owner = server.clone();
            let mut token = 0;
            web.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        owner.request(args)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        SERVERS.with(|servers| servers.borrow_mut().push(Rc::downgrade(&server)));
        Ok(server)
    }
    pub(crate) fn script(&self, origin: &str) -> Option<String> {
        self.manifest
            .as_ref()
            .and_then(|m| app_assets::injection(origin, m))
    }
    fn respond(
        &self,
        args: &ICoreWebView2WebResourceRequestedEventArgs,
        status: u16,
        path: Option<&str>,
        file: Option<VerifiedFile>,
    ) -> Result<()> {
        let content = file.map(stream);
        unsafe {
            let response = self.environment.CreateWebResourceResponse(
                content.as_ref(),
                i32::from(status),
                &HSTRING::from(app_assets::reason(status)),
                &HSTRING::from(app_assets::headers(status, path)),
            )?;
            args.SetResponse(&response)
        }
    }
    fn request(&self, args: ICoreWebView2WebResourceRequestedEventArgs) -> Result<()> {
        unsafe {
            let prior = match args.Response() {
                Ok(response) => Some(response),
                // A request with no response yet reports a null interface. windows-rs
                // surfaces that as an empty error (S_OK); other runtimes use E_POINTER.
                Err(error)
                    if error.code().is_ok()
                        || error.code() == windows::Win32::Foundation::E_POINTER =>
                {
                    None
                }
                Err(error) => {
                    self.respond(&args, 403, None, None)?;
                    return Err(error);
                }
            };
            self.respond(&args, 403, None, None)?;
            let request = args.Request()?;
            let mut uri = PWSTR::null();
            request.Uri(&mut uri)?;
            let uri = webview2_com::take_pwstr(uri);
            if !app_assets::is_asset_url(&uri) {
                return args.SetResponse(prior.as_ref());
            }
            if self.closed.load(Ordering::Acquire) {
                return Ok(());
            }
            let mut method = PWSTR::null();
            request.Method(&mut method)?;
            let method = webview2_com::take_pwstr(method);
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            args.ResourceContext(&mut context)?;
            let document = context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT;
            let answer = app_assets::route(&method, &uri, document, self.manifest.as_ref());
            if document {
                (self.event)("blocked_navigation", "asset document");
            }
            let (Some(path), Some(hash)) = (answer.path, answer.hash) else {
                return self.respond(&args, answer.status, None, None);
            };
            if self.pending.borrow().len() >= MAX_PENDING {
                return self.respond(&args, 503, None, None);
            }
            let deferral = args.GetDeferral()?;
            let id = self.next.get();
            self.next.set(id + 1);
            self.pending.borrow_mut().insert(
                id,
                Pending {
                    args,
                    deferral,
                    path: path.clone(),
                    head: method.eq_ignore_ascii_case("HEAD"),
                },
            );
            self.jobs.borrow_mut().push_back(Job { id, path, hash });
            self.dispatch();
            Ok(())
        }
    }
    fn dispatch(&self) {
        while !self.closed.load(Ordering::Acquire) && self.active.get() < WORKERS {
            let Some(job) = self.jobs.borrow_mut().pop_front() else {
                break;
            };
            let sent = self.sent.clone();
            let root = self.root.clone();
            let id = job.id;
            let closed = self.closed.clone();
            match std::thread::Builder::new()
                .name("fairplay-assets".into())
                .spawn(move || {
                    let file = open_verified_cancellable(&root, &job.path, &job.hash, &|| {
                        closed.load(Ordering::Acquire)
                    })
                    .ok();
                    if !closed.load(Ordering::Acquire) {
                        let _ = sent.send((job.id, file));
                    }
                }) {
                Ok(_) => self.active.set(self.active.get() + 1),
                Err(_) => {
                    let pending = self.pending.borrow_mut().remove(&id);
                    drop(pending);
                }
            }
        }
    }
    fn poll(&self) {
        while let Ok((id, file)) = self.received.try_recv() {
            self.active.set(self.active.get().saturating_sub(1));
            let pending = self.pending.borrow_mut().remove(&id);
            if let Some(pending) = pending {
                if self.closed.load(Ordering::Acquire) {
                    continue;
                }
                if file.is_none() {
                    if self.bad.borrow_mut().insert(pending.path.clone()) {
                        (self.event)("client_assets_tampered", &pending.path);
                    }
                    let _ = self.respond(&pending.args, 404, None, None);
                } else {
                    let _ = self.respond(
                        &pending.args,
                        200,
                        Some(&pending.path),
                        if pending.head { None } else { file },
                    );
                }
            }
        }
        self.dispatch();
    }
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.jobs.borrow_mut().clear();
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        drop(pending);
        while self.received.try_recv().is_ok() {}
    }
}

impl Drop for AssetServer {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let pending = std::mem::take(self.pending.get_mut());
        drop(pending);
    }
}

pub(crate) fn poll() {
    let servers = SERVERS.with(|servers| {
        let mut servers = servers.borrow_mut();
        servers.retain(|server| server.strong_count() > 0);
        servers.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
    });
    for server in servers {
        server.poll();
    }
}

#[cfg(test)]
fn open_verified(root: &Path, relative: &str, hash: &str) -> io::Result<VerifiedFile> {
    open_verified_cancellable(root, relative, hash, &|| false)
}

fn open_verified_cancellable(
    root: &Path,
    relative: &str,
    hash: &str,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<VerifiedFile> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "asset read cancelled",
        ));
    }
    if !root.is_absolute() || !app_assets::safe_path(relative) {
        return Err(io::Error::other("invalid asset path"));
    }
    let path = root.join(relative);
    let mut parents = Vec::new();
    for parent in path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(parent)?;
        let meta = file.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("asset directory is not plain"));
        }
        parents.push(file);
    }
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    if file.metadata()?.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("asset is a reparse point"));
    }
    app_assets::verify_file_cancellable(&mut file, hash, cancelled)?;
    Ok(VerifiedFile {
        file,
        _parents: parents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fairplay-assets-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn verified_stream_holds_exact_file_and_directory_handles_and_independent_clone_cursor() {
        let root = Folder::new();
        let path = root.0.join("a.js");
        std::fs::write(&path, b"abcdef").unwrap();
        let verified = open_verified(&root.0, "a.js", &app_assets::sha256(b"abcdef")).unwrap();
        let stream = stream(verified);
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&root.0, root.0.with_extension("moved")).is_err());
        unsafe {
            let mut data = [0u8; 3];
            let mut got = 0;
            stream
                .Read(data.as_mut_ptr().cast(), 3, Some(&mut got))
                .ok()
                .unwrap();
            assert_eq!(&data, b"abc");
            assert_eq!(got, 3);
            let clone = stream.Clone().unwrap();
            clone.Seek(0, STREAM_SEEK_SET, None).unwrap();
            clone
                .Read(data.as_mut_ptr().cast(), 3, Some(&mut got))
                .ok()
                .unwrap();
            assert_eq!(&data, b"abc");
            stream
                .Read(data.as_mut_ptr().cast(), 3, Some(&mut got))
                .ok()
                .unwrap();
            assert_eq!(&data, b"def");
            assert!(stream.Write(data.as_ptr().cast(), 3, None).is_err());
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG_NONAME).unwrap();
            assert_eq!(stat.cbSize, 6);
        }
        drop(stream);
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(b"changed")
            .unwrap();
        assert!(open_verified(&root.0, "a.js", &app_assets::sha256(b"abcdef")).is_err());
        assert!(open_verified(&root.0, "../a.js", &app_assets::sha256(b"abcdef")).is_err());
    }

    #[test]
    fn cancelled_hashing_releases_every_handle_without_returning_a_stream() {
        let root = Folder::new();
        let path = root.0.join("large.wasm");
        let bytes = vec![7u8; 256 * 1024];
        std::fs::write(&path, &bytes).unwrap();
        let polls = Cell::new(0);
        let result =
            open_verified_cancellable(&root.0, "large.wasm", &app_assets::sha256(&bytes), &|| {
                polls.set(polls.get() + 1);
                polls.get() >= 3
            });
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        OpenOptions::new().write(true).open(path).unwrap();
        assert!(open_verified_cancellable(&root.0, "missing", "", &|| true).is_err());
    }

    #[test]
    fn asset_root_and_child_junctions_never_escape_verification() {
        let root = Folder::new();
        let outside = Folder::new();
        std::fs::write(outside.0.join("a.js"), b"external").unwrap();
        let junction = root.0.join("linked");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside.0)
            .status()
            .unwrap();
        assert!(status.success());
        for (base, path) in [(&root.0, "linked/a.js"), (&junction, "a.js")] {
            assert!(open_verified(base, path, &app_assets::sha256(b"external")).is_err());
        }
        std::fs::remove_dir(&junction).unwrap();
        assert_eq!(std::fs::read(outside.0.join("a.js")).unwrap(), b"external");
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use windows::Win32::Foundation::{E_FAIL, E_POINTER};
    use windows::Win32::System::Com::{CoTaskMemAlloc, IStream};
    use windows::core::{PCWSTR, Ref, implement};

    fn text(raw: &str, output: *mut PWSTR) -> Result<()> {
        let encoded: Vec<u16> = raw.encode_utf16().chain(Some(0)).collect();
        let pointer = unsafe { CoTaskMemAlloc(encoded.len() * 2).cast::<u16>() };
        if pointer.is_null() {
            return Err(E_FAIL.into());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(encoded.as_ptr(), pointer, encoded.len());
            *output = PWSTR(pointer);
        }
        Ok(())
    }
    #[implement(ICoreWebView2WebResourceRequest)]
    struct Request;
    impl ICoreWebView2WebResourceRequest_Impl for Request_Impl {
        fn Uri(&self, output: *mut PWSTR) -> Result<()> {
            text("https://fairplay-assets.example/test.js", output)
        }
        fn Method(&self, output: *mut PWSTR) -> Result<()> {
            text("GET", output)
        }
        fn SetUri(&self, _: &PCWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn SetMethod(&self, _: &PCWSTR) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Content(&self) -> Result<IStream> {
            Err(E_POINTER.into())
        }
        fn SetContent(&self, _: Ref<IStream>) -> Result<()> {
            Err(E_FAIL.into())
        }
        fn Headers(&self) -> Result<ICoreWebView2HttpRequestHeaders> {
            Err(E_FAIL.into())
        }
    }
    #[implement(ICoreWebView2Deferral)]
    struct Deferral {
        completed: Rc<Cell<usize>>,
        on_complete: Rc<dyn Fn()>,
    }
    impl ICoreWebView2Deferral_Impl for Deferral_Impl {
        fn Complete(&self) -> Result<()> {
            self.completed.set(self.completed.get() + 1);
            (self.on_complete)();
            Ok(())
        }
    }
    #[implement(ICoreWebView2WebResourceRequestedEventArgs)]
    struct Args {
        response: Rc<RefCell<Option<ICoreWebView2WebResourceResponse>>>,
        completed: Rc<Cell<usize>>,
        deferred: Rc<Cell<usize>>,
        on_complete: Rc<dyn Fn()>,
    }
    impl ICoreWebView2WebResourceRequestedEventArgs_Impl for Args_Impl {
        fn Request(&self) -> Result<ICoreWebView2WebResourceRequest> {
            Ok(Request.into())
        }
        fn Response(&self) -> Result<ICoreWebView2WebResourceResponse> {
            self.response
                .borrow()
                .clone()
                .ok_or_else(|| E_POINTER.into())
        }
        fn SetResponse(&self, response: Ref<ICoreWebView2WebResourceResponse>) -> Result<()> {
            *self.response.borrow_mut() = response.as_ref().cloned();
            Ok(())
        }
        fn GetDeferral(&self) -> Result<ICoreWebView2Deferral> {
            self.deferred.set(self.deferred.get() + 1);
            Ok(Deferral {
                completed: self.completed.clone(),
                on_complete: self.on_complete.clone(),
            }
            .into())
        }
        fn ResourceContext(&self, context: *mut COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> Result<()> {
            unsafe { *context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH };
            Ok(())
        }
    }
    pub(super) fn check(server: &Rc<AssetServer>, close: Rc<dyn Fn()>) {
        server.poll();
        assert!(server.pending.borrow().is_empty());
        server.active.set(WORKERS);
        let completed = Rc::new(Cell::new(0));
        let deferred = Rc::new(Cell::new(0));
        let reentry_ok = Rc::new(Cell::new(true));
        let observed = reentry_ok.clone();
        let owner = Rc::downgrade(server);
        let reenter_close = close.clone();
        let on_complete: Rc<dyn Fn()> = Rc::new(move || {
            let server = owner.upgrade().unwrap();
            let available = server.pending.try_borrow_mut().is_ok();
            if available {
                reenter_close();
                server.close();
                server.poll();
            } else {
                observed.set(false);
            }
        });
        for index in 0..MAX_PENDING + 1 {
            let response = Rc::new(RefCell::new(None));
            let args: ICoreWebView2WebResourceRequestedEventArgs = Args {
                response: response.clone(),
                completed: completed.clone(),
                deferred: deferred.clone(),
                on_complete: on_complete.clone(),
            }
            .into();
            server.request(args).unwrap();
            let mut status = 0;
            unsafe {
                response
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .StatusCode(&mut status)
                    .unwrap();
            }
            assert_eq!(status, if index == MAX_PENDING { 503 } else { 403 });
        }
        assert_eq!(server.pending.borrow().len(), MAX_PENDING);
        assert_eq!(deferred.get(), MAX_PENDING);
        assert_eq!(completed.get(), 0);
        close();
        assert!(
            reentry_ok.get(),
            "Deferral completion held the pending map borrow"
        );
        assert_eq!(completed.get(), MAX_PENDING);
        assert!(server.pending.borrow().is_empty() && server.jobs.borrow().is_empty());
        server.close();
        assert_eq!(completed.get(), MAX_PENDING);
    }
}

#[cfg(test)]
pub(crate) fn test_queue_bounds(server: &Rc<AssetServer>, close: Rc<dyn Fn()>) {
    queue_tests::check(server, close);
}
