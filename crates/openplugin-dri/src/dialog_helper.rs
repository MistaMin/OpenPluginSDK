//! Open-file and folder dialogs for the X11 view: a helper program started for
//! an editor's request, which the view does not wait on. `zenity` (GTK: GNOME
//! and most desktops) is tried first, then `kdialog` (KDE). The view checks the
//! helper on every tick, and the answer reaches the editor on a later tick, never
//! inside the call that asked. When neither program can be started, the request
//! is answered as cancelled on the next tick and the view shows what to install;
//! the X11 view takes no drops, so the editor then has no other way to be given
//! a file or a folder.
//!
//! A dialog still open when the view goes stays open until the user closes it;
//! its answer goes nowhere.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use openplugin_core::editor::{FileDialog, FolderDialog};

/// The helper programs, in the order they are tried.
pub const HELPERS: [&str; 2] = ["zenity", "kdialog"];

/// What the editor asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    File(FileDialog),
    Folder(FolderDialog),
}

/// The answer for the editor: the request's tag and what was chosen (`None`:
/// cancelled, or no dialog). A folder request has at most one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    File(u32, Option<Vec<PathBuf>>),
    Folder(u32, Option<PathBuf>),
}

impl Request {
    /// The answer to this request with `paths` (`None` for a cancel).
    pub fn answer(&self, paths: Option<Vec<PathBuf>>) -> Answer {
        match self {
            Request::File(request) => Answer::File(request.tag, paths.filter(|p| !p.is_empty())),
            Request::Folder(request) => Answer::Folder(request.tag, paths.and_then(|p| p.into_iter().next())),
        }
    }
}

/// The arguments for `helper` (a program named `kdialog…` takes KDE's, any
/// other zenity's) to show `request`.
pub fn arguments(helper: &str, request: &Request) -> Vec<OsString> {
    let kde = Path::new(helper).file_name().is_some_and(|name| name.as_bytes().starts_with(b"kdialog"));
    let mut args: Vec<OsString> = Vec::new();
    let title = match request {
        Request::File(r) => r.title.as_str(),
        Request::Folder(r) => r.title.as_str(),
    };
    if kde {
        if !title.is_empty() {
            args.extend(["--title".into(), title.into()]);
        }
        // kdialog opens in the folder it is given; the home folder, as zenity does.
        let start = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
        match request {
            Request::Folder(_) => args.extend(["--getexistingdirectory".into(), start]),
            Request::File(r) => {
                args.extend(["--getopenfilename".into(), start]);
                let patterns = patterns(&r.extensions);
                if !patterns.is_empty() {
                    args.push(format!("{patterns}|Files ({patterns})").into());
                }
                if r.multiple {
                    args.extend(["--multiple".into(), "--separate-output".into()]);
                }
            }
        }
    } else {
        args.push("--file-selection".into());
        if !title.is_empty() {
            args.push(format!("--title={title}").into());
        }
        match request {
            Request::Folder(_) => args.push("--directory".into()),
            Request::File(r) => {
                if r.multiple {
                    args.extend(["--multiple".into(), "--separator=\n".into()]);
                }
                let patterns = patterns(&r.extensions);
                if !patterns.is_empty() {
                    args.push(format!("--file-filter=Files | {patterns}").into());
                    args.push("--file-filter=All files | *".into());
                }
            }
        }
    }
    args
}

/// `*.wav *.WAV …`: the dialogs' patterns are case-sensitive, a request's
/// extensions are not.
fn patterns(extensions: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    for extension in extensions {
        let clean: String = extension.trim().trim_start_matches('.').chars().filter(|c| !c.is_whitespace() && !"|*?[]\n".contains(*c)).collect();
        if clean.is_empty() {
            continue;
        }
        for case in [clean.to_lowercase(), clean.to_uppercase()] {
            let pattern = format!("*.{case}");
            if !out.contains(&pattern) {
                out.push(pattern);
            }
        }
    }
    out.join(" ")
}

/// The paths a helper printed, one per line (bytes, as Linux paths are).
pub fn parse(output: &[u8]) -> Vec<PathBuf> {
    output
        .split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
        .map(|line| PathBuf::from(OsStr::from_bytes(line)))
        .collect()
}

/// A helper the view started, until it answers.
pub struct Running {
    request: Request,
    answer: Receiver<Option<Vec<PathBuf>>>,
}

impl Running {
    /// Starts the first of `helpers` that can be started for `request`, with a
    /// thread that waits for it to end; `None` when none could.
    pub fn start(request: Request, helpers: &[&str]) -> Option<Running> {
        for helper in helpers {
            let child = Command::new(helper).args(arguments(helper, &request)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
            let Ok(child) = child else { continue };
            let (send, answer) = mpsc::channel();
            // When the thread cannot be made, the sender goes with it and the answer is a cancel.
            let _ = std::thread::Builder::new().name("openplugin-dialog".into()).spawn(move || {
                let paths = child.wait_with_output().ok().and_then(|output| output.status.success().then(|| parse(&output.stdout)));
                let _ = send.send(paths);
            });
            return Some(Running { request, answer });
        }
        None
    }

    /// The answer once the helper has ended; `None` while it runs.
    pub fn poll(&self) -> Option<Answer> {
        match self.answer.try_recv() {
            Ok(paths) => Some(self.request.answer(paths)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(self.request.answer(None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn file(tag: u32, extensions: &[&str], multiple: bool) -> Request {
        Request::File(FileDialog { tag, title: "Choose a sample".into(), extensions: extensions.iter().map(|e| e.to_string()).collect(), multiple })
    }

    fn folder(tag: u32) -> Request {
        Request::Folder(FolderDialog { tag, title: "Where should the files go?".into() })
    }

    /// A folder of its own for each test, holding stand-ins for the helpers.
    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openplugin-dialog-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A helper stand-in named `name` that writes its arguments next to itself, prints `output`
    /// and exits with `status`.
    fn helper(dir: &Path, name: &str, output: &str, status: i32) -> String {
        let path = dir.join(name);
        let script = format!("#!/bin/sh\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$0.args\"\nprintf '{output}'\nexit {status}\n");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_string()
    }

    fn args_of(helper: &str) -> Vec<String> {
        let bytes = std::fs::read(format!("{helper}.args")).unwrap();
        bytes.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect()
    }

    fn wait(running: &Running) -> Answer {
        let start = Instant::now();
        loop {
            if let Some(answer) = running.poll() {
                return answer;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the helper never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn zenity_arguments() {
        let args: Vec<String> = arguments("zenity", &file(1, &["wav", ".AIF"], true)).into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(
            args,
            [
                "--file-selection",
                "--title=Choose a sample",
                "--multiple",
                "--separator=\n",
                "--file-filter=Files | *.wav *.WAV *.aif *.AIF",
                "--file-filter=All files | *",
            ]
        );
        let args: Vec<String> = arguments("/usr/bin/zenity", &folder(2)).into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(args, ["--file-selection", "--title=Where should the files go?", "--directory"]);
        let plain = Request::File(FileDialog { tag: 3, title: String::new(), extensions: vec![" ".into(), "*".into()], multiple: false });
        assert_eq!(arguments("zenity", &plain), [OsString::from("--file-selection")]);
    }

    #[test]
    fn kdialog_arguments() {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let args: Vec<String> = arguments("/usr/bin/kdialog", &file(1, &["wav"], true)).into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(args, ["--title", "Choose a sample", "--getopenfilename", &home, "*.wav *.WAV|Files (*.wav *.WAV)", "--multiple", "--separate-output"]);
        let args: Vec<String> = arguments("kdialog", &folder(2)).into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(args, ["--title", "Where should the files go?", "--getexistingdirectory", &home]);
    }

    #[test]
    fn output_is_one_path_per_line_in_bytes() {
        assert_eq!(parse(b"/a/one.wav\n"), [PathBuf::from("/a/one.wav")]);
        assert_eq!(parse(b"/a/one.wav\r\n\n/b/two.wav"), [PathBuf::from("/a/one.wav"), PathBuf::from("/b/two.wav")]);
        assert!(parse(b"").is_empty() && parse(b"\n\n").is_empty());
        // A name that is not UTF-8 stays as the bytes it is.
        assert_eq!(parse(b"/a/\xff.wav\n")[0].as_os_str().as_bytes(), b"/a/\xff.wav");
    }

    #[test]
    fn a_folder_or_files_come_back_from_the_helper() {
        let dir = scratch("answers");
        let zenity = helper(&dir, "zenity", "/a/one.wav\\n/a/two.wav\\n", 0);
        let running = Running::start(file(5, &["wav"], true), &[&zenity]).expect("started");
        assert_eq!(wait(&running), Answer::File(5, Some(vec![PathBuf::from("/a/one.wav"), PathBuf::from("/a/two.wav")])));
        assert_eq!(args_of(&zenity), arguments(&zenity, &file(5, &["wav"], true)).into_iter().map(|a| a.into_string().unwrap()).collect::<Vec<_>>());
        // A folder: the first line only.
        let kdialog = helper(&dir, "kdialog", "/a/stems\\n", 0);
        let running = Running::start(folder(6), &[&kdialog]).expect("started");
        assert_eq!(wait(&running), Answer::Folder(6, Some(PathBuf::from("/a/stems"))));
        assert_eq!(args_of(&kdialog)[2], "--getexistingdirectory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_helper_falls_back_and_none_answers_nothing() {
        let dir = scratch("fallback");
        let kdialog = helper(&dir, "kdialog", "/a/stems\\n", 0);
        let missing = dir.join("zenity-not-installed");
        let running = Running::start(folder(7), &[missing.to_str().unwrap(), &kdialog]).expect("the second helper started");
        assert_eq!(wait(&running), Answer::Folder(7, Some(PathBuf::from("/a/stems"))));
        // Neither helper there: no dialog, and the view answers the request as cancelled.
        assert!(Running::start(folder(8), &[missing.to_str().unwrap()]).is_none());
        assert_eq!(folder(8).answer(None), Answer::Folder(8, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_or_an_empty_answer_is_none() {
        let dir = scratch("cancel");
        let cancel = helper(&dir, "zenity", "", 1);
        let running = Running::start(file(9, &[], false), &[&cancel]).expect("started");
        assert_eq!(wait(&running), Answer::File(9, None));
        let empty = helper(&dir, "kdialog", "\\n", 0);
        let running = Running::start(folder(10), &[&empty]).expect("started");
        assert_eq!(wait(&running), Answer::Folder(10, None));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
