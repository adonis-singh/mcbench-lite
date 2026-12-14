//! The Antigravity CLI in the app's VM on macOS: the Linux route's box
//! ([`crate::proxy::agy_box_args`], the allow-list proxy, the relay at
//! `/run/mcbench-relay`), run by the guest agent, which the app reaches
//! through a stream of its own for each process, as the WSL route reaches
//! Codex through `wsl.exe` (`crate::wsl_codex`).
//!
//! | What the box needs | On Linux | In the VM |
//! |---|---|---|
//! | The person's profile | `<data>/antigravity` bound read-write at `/agy-home` | the same folder, the VM's share `agy-profile` at [`PROFILE`], bound read-write at `/agy-home` |
//! | The agy install | the tools folder's, its program execute-only, bound read-only at `/opt/agy` | the tools folder, the VM's read-only share `tools` at [`TOOLS`]: before each box the install is copied to the VM's own disk under [`INSTALLS`] (again only when one of its files changed), its programs made execute-only there (`crate::proxy::execute_only`), and the copy bound read-only at `/opt/agy` |
//! | The run's config files, workspace, temporary folder, the proxy's log | under the chat's folder (the config files in the run's folder) | the same folders under the chat's folder (the config files copied to `config-<run>` beside them): the data folder's `harness`, the VM's share `harness` at [`HARNESS`] |
//! | The bridge's and the proxy's sockets | the run's folder | [`sock_dir`], in the VM's memory |
//! | The proxy | in the app | in the box's stream (`agy box`), outside the box, as the agent's user |
//! | The tool bridge | `mcp.sock`, served by the app | `mcp.sock`, served by the stream `agy bridge <run>`, which the app joins to a connection to its own `mcp.sock` (`join_bridge`) |
//! | The limits | the systemd scope's | a cgroup of each stream's own beside the agent's boxes, with the same values ([`crate::proxy::CODEX_LIMITS`]) |
//!
//! Streams: the app serves a Unix socket of its own (`macos::gateway`) and
//! joins each connection to it to a new vsock connection to the agent's
//! port. The agent takes its first connection as its calls' stream and each
//! later one from the host (CID 2) as a stream (`serve_streams`): the
//! first frame is the argv, `agy box <run> <log> <hosts> -- <box...>` or
//! `agy bridge <run>`, which the agent runs as itself (its user) in a cgroup
//! of the stream's own; frames carry its stdin, its stdout and stderr and
//! its exit code ([`kind`]). The connection's end kills everything in that
//! cgroup. A run's folder ([`run_folder`]) lives while a stream of the run
//! does. `sandbox-agent vm-stream <gateway> <argv...>` is the app's side as
//! a program (`stream_main`): its stdin, stdout and stderr are the
//! stream's, its exit code the stream's process's.

#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::path::Path;

/// Where the data folder's `harness` folder is in the VM.
pub const HARNESS: &str = "/mnt/harness";
/// Where the person's Antigravity profile folder is in the VM.
pub const PROFILE: &str = "/mnt/agy-profile";
/// Where the app's tools folder is in the VM, read only.
pub const TOOLS: &str = "/mnt/tools";
/// The execute-only copies of the installs, on the VM's own disk.
pub const INSTALLS: &str = "/var/mcbench/.cli";
/// The runs' folders, in the VM's memory.
pub const RUNS: &str = "/var/mcbench/.run";
/// The guest base's agent, which is also the box's relay.
pub const AGENT: &str = "/usr/bin/mcbench-sandbox-agent";

/// The share tags of [`HARNESS`], [`PROFILE`] and [`TOOLS`] (`guest/init`
/// mounts each by its tag).
pub const SHARES: [(&str, &str); 3] = [
    ("harness", HARNESS),
    ("agy-profile", PROFILE),
    ("tools", TOOLS),
];

/// The run `run`'s folder in the VM.
pub fn run_folder(run: &str) -> String {
    format!("{RUNS}/cli-{run}")
}

/// The run `run`'s socket folder in the VM, bound at `/run/mcbench`.
pub fn sock_dir(run: &str) -> String {
    format!("{}/sock", run_folder(run))
}

/// The root filesystem of sha256 `sha256` as the agent unpacked it in the
/// VM (its sandbox folder is `/var/mcbench`).
pub fn rootfs(sha256: &str) -> String {
    format!("/var/mcbench/.rootfs-{sha256}/rootfs")
}

/// Whether `run` is a run's name (the app's `mcb-XXXXXX`).
pub fn is_run(run: &str) -> bool {
    !run.is_empty() && run.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A stream's frames: a 4-byte big-endian length (of what follows), the
/// kind, the body (as `crate::agent`'s).
pub mod kind {
    /// app to guest, first: the argv, a JSON array of strings.
    pub const ARGV: u8 = 1;
    /// app to guest: bytes for the process's stdin.
    pub const STDIN: u8 = 2;
    /// app to guest: the process's stdin ends.
    pub const STDIN_END: u8 = 3;
    /// guest to app: bytes the process wrote to its stdout.
    pub const STDOUT: u8 = 4;
    /// guest to app: bytes the process wrote to its stderr.
    pub const STDERR: u8 = 5;
    /// guest to app, last: the process's exit code (128 and the signal's
    /// number for one a signal ended), JSON.
    pub const EXIT: u8 = 6;
}

#[cfg(unix)]
fn write_frame(writer: &mut impl Write, kind: u8, body: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(body.len() + 1).expect("a frame under 4 GiB");
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.push(kind);
    frame.extend_from_slice(body);
    writer.write_all(&frame)?;
    writer.flush()
}

#[cfg(unix)]
fn read_frame(reader: &mut impl Read) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut length = [0u8; 4];
    match reader.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > crate::agent::MAX_FRAME {
        return Err(std::io::Error::other(format!("a frame of {length} bytes")));
    }
    let mut frame = vec![0u8; length];
    reader.read_exact(&mut frame)?;
    let kind = frame.remove(0);
    Ok(Some((kind, frame)))
}

/// Opens a stream of `argv` in the VM through the app's socket `gateway`.
#[cfg(unix)]
pub fn open(gateway: &Path, argv: &[String]) -> std::io::Result<std::os::unix::net::UnixStream> {
    let mut connection = mcbench_relay::connect_unix(gateway)?;
    write_frame(
        &mut connection,
        kind::ARGV,
        &serde_json::to_vec(argv).expect("an argv serialises"),
    )?;
    Ok(connection)
}

/// Carries `stdin` to the stream's process (on a thread of its own) and
/// its stdout and stderr to `stdout` and `stderr`, until the process's exit
/// code, which it answers.
#[cfg(unix)]
pub fn pump(
    connection: std::os::unix::net::UnixStream,
    mut stdin: impl Read + Send + 'static,
    mut stdout: impl Write,
    mut stderr: impl Write,
) -> std::io::Result<i32> {
    let mut to = connection.try_clone()?;
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; 65536];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) | Err(_) => {
                    let _ = write_frame(&mut to, kind::STDIN_END, &[]);
                    return;
                }
                Ok(n) => {
                    if write_frame(&mut to, kind::STDIN, &buffer[..n]).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let mut from = connection;
    loop {
        match read_frame(&mut from)? {
            Some((kind::STDOUT, bytes)) => {
                stdout.write_all(&bytes)?;
                stdout.flush()?;
            }
            Some((kind::STDERR, bytes)) => {
                stderr.write_all(&bytes)?;
                stderr.flush()?;
            }
            Some((kind::EXIT, code)) => {
                return serde_json::from_slice(&code).map_err(std::io::Error::other);
            }
            Some((other, _)) => {
                return Err(std::io::Error::other(format!(
                    "the VM sent a stream frame of kind {other}"
                )));
            }
            None => {
                return Err(std::io::Error::other(
                    "the VM ended the stream before its process ended",
                ));
            }
        }
    }
}

/// `vm-stream <gateway> <argv...>`: the stream of `argv` on this process's
/// stdin, stdout and stderr; it exits with the stream's process's code.
#[cfg(unix)]
pub fn stream_main(gateway: &str, argv: &[String]) -> ! {
    let code = open(Path::new(gateway), argv).and_then(|connection| {
        pump(
            connection,
            std::io::stdin(),
            std::io::stdout(),
            std::io::stderr(),
        )
    });
    match code {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("mcbench vm-stream: {error}");
            std::process::exit(1)
        }
    }
}

/// The run's tool bridge in the VM (the stream `agy bridge <run>`,
/// listening on the box's `mcp.sock`), joined to a connection to the app's
/// own bridge at `socket`; [`Joined::stop`] ends it.
#[cfg(unix)]
pub struct Joined {
    connections: [std::os::unix::net::UnixStream; 2],
}

#[cfg(unix)]
impl Joined {
    /// Ends the stream (the VM ends its process) and the connection to the
    /// app's bridge.
    pub fn stop(&self) {
        for connection in &self.connections {
            let _ = connection.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// What the bridge's stream writes to its stderr: "ready" once it listens,
/// else the last line it wrote when it ends.
#[cfg(unix)]
struct Ready {
    said: Option<std::sync::mpsc::Sender<Result<(), String>>>,
    line: Vec<u8>,
    last: String,
}

#[cfg(unix)]
impl Write for Ready {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        for byte in bytes {
            if *byte != b'\n' {
                self.line.push(*byte);
                continue;
            }
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
            if line == "ready" {
                if let Some(said) = self.said.take() {
                    let _ = said.send(Ok(()));
                }
            } else {
                self.last = line;
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Ready {
    fn drop(&mut self) {
        if let Some(said) = self.said.take() {
            let _ = said.send(Err(std::mem::take(&mut self.last)));
        }
    }
}

/// Starts the run `run`'s tool bridge in the VM through `gateway` and joins
/// it to a connection to the app's bridge at `socket`, once the bridge in
/// the VM listens.
#[cfg(unix)]
pub fn join_bridge(gateway: &Path, run: &str, socket: &Path) -> Result<Joined, String> {
    let argv = ["agy", "bridge", run].map(String::from);
    let stream = open(gateway, &argv).map_err(|e| format!("{}: {e}", gateway.display()))?;
    let app =
        mcbench_relay::connect_unix(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    let clone = |c: &std::os::unix::net::UnixStream| c.try_clone().map_err(|e| e.to_string());
    let joined = Joined {
        connections: [clone(&stream)?, clone(&app)?],
    };
    let (said, ready) = std::sync::mpsc::channel();
    let (to_app, from_app) = (clone(&app)?, app);
    std::thread::spawn(move || {
        let _ = pump(
            stream,
            from_app,
            to_app,
            Ready {
                said: Some(said),
                line: Vec::new(),
                last: String::new(),
            },
        );
    });
    match ready.recv_timeout(std::time::Duration::from_secs(60)) {
        Ok(Ok(())) => Ok(joined),
        Ok(Err(last)) => {
            joined.stop();
            Err(format!(
                "The Antigravity CLI's tool bridge in the VM did not start: {last}"
            ))
        }
        Err(_) => {
            joined.stop();
            Err("The Antigravity CLI's tool bridge in the VM did not start within 60 s".to_owned())
        }
    }
}

#[cfg(target_os = "linux")]
pub use guest::{main, serve_streams};

#[cfg(target_os = "linux")]
mod guest {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use super::{INSTALLS, TOOLS, is_run, kind, read_frame, run_folder, sock_dir, write_frame};

    fn fail(what: impl std::fmt::Display) -> ! {
        eprintln!("mcbench agy: {what}");
        std::process::exit(1)
    }

    /// Accepts the host's streams on `listener` (the agent's vsock port,
    /// after its first connection), each on a thread of its own, its
    /// process's cgroup under `cgroup` (the agent's delegated folder). A
    /// connection from anywhere but the host (CID 2) is closed unread.
    pub fn serve_streams(listener: OwnedFd, cgroup: PathBuf) {
        loop {
            let (connection, cid) = match crate::agent::vsock_accept(&listener) {
                Ok(accepted) => accepted,
                Err(error) => {
                    eprintln!("mcbench sandbox agent: accepting a stream: {error}");
                    continue;
                }
            };
            if cid != libc::VMADDR_CID_HOST {
                continue;
            }
            let cgroup = cgroup.clone();
            std::thread::spawn(move || {
                if let Err(error) = serve(connection, &cgroup) {
                    eprintln!("mcbench sandbox agent: a stream: {error}");
                }
            });
        }
    }

    /// The runs whose folder a stream holds, with how many.
    static HELD: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

    /// The run's folder and its socket folder, made by its first stream and
    /// removed with its last.
    struct Run(String);

    impl Run {
        fn hold(run: &str) -> Result<Run, String> {
            let mut held = HELD.lock().expect("the runs");
            let count = held
                .get_or_insert_with(HashMap::new)
                .entry(run.to_owned())
                .or_insert(0);
            if *count == 0 {
                let sock = sock_dir(run);
                std::fs::create_dir_all(&sock).map_err(|e| format!("{sock}: {e}"))?;
            }
            *count += 1;
            Ok(Run(run.to_owned()))
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let mut held = HELD.lock().expect("the runs");
            let runs = held.get_or_insert_with(HashMap::new);
            let count = runs.get_mut(&self.0).expect("a held run");
            *count -= 1;
            if *count == 0 {
                runs.remove(&self.0);
                let _ = std::fs::remove_dir_all(run_folder(&self.0));
            }
        }
    }

    /// A stream's cgroup: made with the CLI boxes' limits, and, when
    /// dropped, everything in it killed and the folder removed.
    struct Group(PathBuf);

    impl Group {
        fn make(parent: &Path) -> Result<Group, String> {
            let name = format!(
                "stream-{}",
                crate::backend::sentinel_token().trim_start_matches("__MCB_")
            );
            let dir = parent.join(name);
            std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let group = Group(dir);
            for (file, value) in crate::proxy::CODEX_LIMITS {
                let path = group.0.join(file);
                std::fs::write(&path, value).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok(group)
        }

        fn kill(&self) {
            let _ = std::fs::write(self.0.join("cgroup.kill"), "1");
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            self.kill();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::fs::read_to_string(self.0.join("cgroup.events"))
                .is_ok_and(|events| events.lines().any(|l| l == "populated 1"))
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Err(error) = std::fs::remove_dir(&self.0) {
                eprintln!(
                    "mcbench sandbox agent: removing {}: {error}",
                    self.0.display()
                );
            }
        }
    }

    /// One stream: its argv, its process in a cgroup of its own, its frames.
    fn serve(connection: OwnedFd, cgroup: &Path) -> Result<(), String> {
        let mut reader = std::fs::File::from(connection);
        let writer = Arc::new(Mutex::new(reader.try_clone().map_err(|e| e.to_string())?));
        let argv: Vec<String> = match read_frame(&mut reader).map_err(|e| e.to_string())? {
            Some((kind::ARGV, body)) => serde_json::from_slice(&body).map_err(|e| e.to_string())?,
            other => return Err(format!("a stream began with {other:?}, not its argv")),
        };
        let run = match argv
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["agy", "box" | "bridge", run, ..] if is_run(run) => run.to_string(),
            _ => return Err(format!("{argv:?} is not a stream of the VM's")),
        };
        let _run = Run::hold(&run)?;
        let group = Group::make(cgroup)?;
        let procs: OwnedFd = std::fs::OpenOptions::new()
            .write(true)
            .open(group.0.join("cgroup.procs"))
            .map_err(|e| format!("{}/cgroup.procs: {e}", group.0.display()))?
            .into();
        let program = std::env::current_exe().map_err(|e| format!("the agent's path: {e}"))?;
        let mut command = mcbench_spawn::command(&program);
        command
            .args(&argv)
            .env_clear()
            .env("PATH", "/usr/bin")
            .current_dir("/")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let fd = procs.as_raw_fd();
        // SAFETY: pre_exec in the forked child: write(2) of a short buffer to
        // a descriptor opened before the fork is async-signal-safe. "0" moves
        // the writer.
        unsafe {
            command.pre_exec(move || {
                if libc::write(fd, b"0".as_ptr() as *const _, 1) != 1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        drop(procs);
        let pump = |mut from: Box<dyn Read + Send>, frame: u8| {
            let writer = writer.clone();
            std::thread::spawn(move || {
                let mut buffer = vec![0u8; 65536];
                while let Ok(n) = from.read(&mut buffer) {
                    if n == 0
                        || write_frame(
                            &mut *writer.lock().expect("the stream"),
                            frame,
                            &buffer[..n],
                        )
                        .is_err()
                    {
                        break;
                    }
                }
            })
        };
        let out = pump(Box::new(child.stdout.take().expect("piped")), kind::STDOUT);
        let err = pump(Box::new(child.stderr.take().expect("piped")), kind::STDERR);
        let mut stdin = child.stdin.take();
        let raw = reader.as_raw_fd();
        let killer = group.0.join("cgroup.kill");
        let waiter = {
            let writer = writer.clone();
            std::thread::spawn(move || {
                let code = match child.wait() {
                    Ok(status) => {
                        use std::os::unix::process::ExitStatusExt;
                        status
                            .code()
                            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
                    }
                    Err(_) => 1,
                };
                // What the process left (it ended its box) goes with it, so
                // its output ends.
                let _ = std::fs::write(&killer, "1");
                let _ = out.join();
                let _ = err.join();
                let _ = write_frame(
                    &mut *writer.lock().expect("the stream"),
                    kind::EXIT,
                    code.to_string().as_bytes(),
                );
                // SAFETY: shutdown of the connection's socket, which the
                // reader below holds open until this thread is joined.
                unsafe { libc::shutdown(raw, libc::SHUT_RDWR) };
            })
        };
        loop {
            match read_frame(&mut reader) {
                Ok(Some((kind::STDIN, bytes))) => {
                    if let Some(pipe) = &mut stdin
                        && pipe.write_all(&bytes).and_then(|()| pipe.flush()).is_err()
                    {
                        stdin = None;
                    }
                }
                Ok(Some((kind::STDIN_END, _))) => stdin = None,
                _ => break,
            }
        }
        drop(stdin);
        // The app ended the stream, or its process ended.
        group.kill();
        let _ = waiter.join();
        drop(group);
        Ok(())
    }

    /// `agy <verb> ...`, a stream's process, as the agent's user.
    pub fn main(verb: &[String]) -> ! {
        match verb
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["bridge", run] if is_run(run) => bridge(run),
            ["box", run, log, hosts, "--", boxed @ ..] if is_run(run) && !boxed.is_empty() => {
                run_box(run, log, hosts, boxed)
            }
            _ => fail("usage: agy bridge <run> | box <run> <log> <hosts> -- <box...>"),
        }
    }

    /// The run's `mcp.sock` for one connection, carried over stdin and
    /// stdout; "ready" on stderr once it listens.
    fn bridge(run: &str) -> ! {
        let socket = Path::new(&sock_dir(run)).join("mcp.sock");
        let listener = mcbench_relay::bind_unix(&socket).unwrap_or_else(|e| fail(e));
        eprintln!("ready");
        let (connection, _) = listener.accept().unwrap_or_else(|e| fail(e));
        let mut to_bridge = connection.try_clone().unwrap_or_else(|e| fail(e));
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin(), &mut to_bridge);
            let _ = to_bridge.shutdown(std::net::Shutdown::Write);
        });
        let mut from_bridge = connection;
        let mut out = std::io::stdout();
        let mut buffer = [0u8; 65536];
        loop {
            match from_bridge.read(&mut buffer) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(n) => {
                    if out
                        .write_all(&buffer[..n])
                        .and_then(|()| out.flush())
                        .is_err()
                    {
                        std::process::exit(0)
                    }
                }
            }
        }
    }

    /// Each file under `dir` (relative path, size, modification time,
    /// mode), in order: what the install's copy is made from.
    fn stamp(dir: &Path) -> Result<String, String> {
        use std::os::unix::fs::MetadataExt;
        let mut lines = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(folder) = stack.pop() {
            for entry in
                std::fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?
            {
                let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                if meta.is_dir() {
                    stack.push(path.clone());
                }
                lines.push(format!(
                    "{}\t{}\t{}.{}\t{:o}",
                    path.strip_prefix(dir).unwrap_or(&path).display(),
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.mode()
                ));
            }
        }
        lines.sort();
        Ok(lines.join("\n"))
    }

    fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
        std::fs::create_dir(to).map_err(|e| format!("{}: {e}", to.display()))?;
        for entry in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            let meta = std::fs::symlink_metadata(&source)
                .map_err(|e| format!("{}: {e}", source.display()))?;
            if meta.is_dir() {
                copy_tree(&source, &target)?;
            } else if meta.file_type().is_symlink() {
                let link = std::fs::read_link(&source)
                    .map_err(|e| format!("{}: {e}", source.display()))?;
                std::os::unix::fs::symlink(link, &target)
                    .map_err(|e| format!("{}: {e}", target.display()))?;
            } else {
                // The mode comes with the copy.
                std::fs::copy(&source, &target)
                    .map_err(|e| format!("{}: {e}", source.display()))?;
            }
        }
        Ok(())
    }

    /// The install `source` (a folder under [`TOOLS`]) as its execute-only
    /// copy on the VM's disk, `<INSTALLS>/<its name>`: made again only when
    /// a file of the install changed, one caller at a time.
    fn installed(source: &Path) -> Result<PathBuf, String> {
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| is_run(&n.replace('.', "-")))
            .ok_or_else(|| format!("{} is not an install's folder", source.display()))?;
        if !source.starts_with(TOOLS) {
            return Err(format!("{} is not under {TOOLS}", source.display()));
        }
        let root = Path::new(INSTALLS);
        std::fs::create_dir_all(root).map_err(|e| format!("{INSTALLS}: {e}"))?;
        let lock = std::fs::File::create(root.join(format!("{name}.lock")))
            .map_err(|e| format!("{INSTALLS}/{name}.lock: {e}"))?;
        // SAFETY: flock of a file this process opened; the lock goes with
        // the descriptor.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let stamp = stamp(source)?;
        let copy = root.join(name);
        let stamp_file = root.join(format!("{name}.stamp"));
        if copy.is_dir() && std::fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
            return Ok(copy);
        }
        let pid = std::process::id();
        let partial = root.join(format!("{name}.partial-{pid}"));
        let _ = std::fs::remove_dir_all(&partial);
        copy_tree(source, &partial)?;
        crate::proxy::execute_only(&partial)?;
        // SAFETY: sync takes no argument. The disk has no journal: the copy
        // is on it before its name is.
        unsafe { libc::sync() };
        if copy.exists() {
            let old = root.join(format!("{name}.old-{pid}"));
            std::fs::rename(&copy, &old).map_err(|e| format!("{}: {e}", copy.display()))?;
            let _ = std::fs::remove_dir_all(&old);
        }
        std::fs::rename(&partial, &copy).map_err(|e| format!("{}: {e}", copy.display()))?;
        std::fs::write(&stamp_file, &stamp)
            .map_err(|e| format!("{}: {e}", stamp_file.display()))?;
        // SAFETY: as above.
        unsafe { libc::sync() };
        Ok(copy)
    }

    /// The box of `run`: its install made execute-only on the VM's disk,
    /// the root filesystem's variables put in, the allow-list proxy on the
    /// run's `egress.sock` (its log `log`, its hosts `hosts`), then the box
    /// under an empty binfmt_misc of its own, its stdin, stdout and stderr
    /// this process's; it exits with the box's code.
    fn run_box(run: &str, log: &str, hosts: &str, boxed: &[&str]) -> ! {
        let sock = PathBuf::from(sock_dir(run));
        let rootfs = boxed
            .iter()
            .position(|a| *a == "--overlay-src")
            .and_then(|i| boxed.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(|| fail("the box names no root filesystem"));
        let unpacked = crate::linux::rootfs::check(rootfs.parent().unwrap_or(&rootfs))
            .unwrap_or_else(|e| fail(e));
        let boxed: Vec<String> = boxed.iter().map(|a| (*a).to_string()).collect();
        let mut boxed = crate::proxy::insert_image_env(&boxed, &unpacked.image.env);
        let at = boxed
            .windows(3)
            .position(|w| w[0] == "--ro-bind" && w[2] == "/opt/agy")
            .unwrap_or_else(|| fail("the box binds no agy install at /opt/agy"));
        let copy = installed(Path::new(&boxed[at + 1])).unwrap_or_else(|e| fail(e));
        boxed[at + 1] = copy.to_string_lossy().into_owned();
        let socket = sock.join("egress.sock");
        let allowed: Vec<String> = hosts
            .split(',')
            .filter(|h| !h.is_empty())
            .map(str::to_string)
            .collect();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (proxy_socket, log) = (socket.clone(), PathBuf::from(log));
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a tokio runtime");
            runtime.block_on(async move {
                match crate::proxy::start_egress_proxy(&proxy_socket, allowed, log).await {
                    Ok(_proxy) => {
                        let _ = ready_tx.send(Ok(()));
                        std::future::pending::<()>().await
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                    }
                }
            });
        });
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => fail(format!("the egress proxy on {}: {error}", socket.display())),
            Err(_) => fail("the egress proxy's thread ended"),
        }
        let binfmt = Path::new(&run_folder(run)).join("binfmt");
        std::fs::create_dir_all(&binfmt)
            .unwrap_or_else(|e| fail(format!("{}: {e}", binfmt.display())));
        let program = std::env::current_exe().unwrap_or_else(|e| fail(e));
        let status = mcbench_spawn::command(&program)
            .arg("binfmt")
            .arg(&binfmt)
            .args(&boxed)
            .env_clear()
            .env("PATH", "/usr/bin")
            .status()
            .unwrap_or_else(|e| fail(format!("{}: {e}", boxed[0])));
        // What the stream's cgroup counted when the box ended at a limit (an
        // OOM kill, the task limit), for whoever reads why it ended; a box
        // that ended by itself (a refused sign-in's code) adds nothing.
        let counted = |file: &str, key: &str| {
            let ours = std::fs::read_to_string("/proc/self/cgroup")
                .ok()
                .and_then(|c| {
                    c.lines()
                        .find_map(|l| l.strip_prefix("0::").map(str::to_owned))
                })
                .map(|p| Path::new("/sys/fs/cgroup").join(p.trim_start_matches('/')));
            ours.and_then(|dir| std::fs::read_to_string(dir.join(file)).ok())
                .and_then(|text| {
                    text.lines()
                        .find_map(|l| l.strip_prefix(key)?.trim().parse::<u64>().ok())
                })
                .unwrap_or(0)
        };
        if !status.success()
            && (counted("memory.events", "oom_kill ") > 0 || counted("pids.events", "max ") > 0)
        {
            let ours = std::fs::read_to_string("/proc/self/cgroup")
                .ok()
                .and_then(|c| {
                    c.lines()
                        .find_map(|l| l.strip_prefix("0::").map(|p| p.to_string()))
                })
                .map(|p| Path::new("/sys/fs/cgroup").join(p.trim_start_matches('/')));
            let events = |file: &str| {
                ours.as_ref()
                    .and_then(|dir| std::fs::read_to_string(dir.join(file)).ok())
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            eprintln!(
                "mcbench agy: the box ended with {status}; memory.events: {}; pids.events: {}",
                events("memory.events"),
                events("pids.events")
            );
        }
        use std::os::unix::process::ExitStatusExt;
        std::process::exit(
            status
                .code()
                .unwrap_or_else(|| (-status.signal().unwrap_or(0)) & 0xff),
        )
    }
}
