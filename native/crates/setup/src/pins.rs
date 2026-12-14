//! Pinned downloads (`server/tools.js`): a download is kept only when its
//! sha256 is the pinned one, and appears whole (a rename); a program is
//! pinned per platform and installed into a folder named after its version,
//! which appears whole, so a folder that exists is a finished install. The
//! native app's pinned programs are the provider CLIs (Claude Code and
//! Codex, installed on request: `mcbench-providers`); the `bash` root
//! filesystem is a pinned download the sandbox unpacks.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::Digest;

use crate::jar::hex;
use crate::steps::Bytes;

/// A download's address and the sha256 and size of its bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// Its address.
    pub url: String,
    /// The sha256 of its bytes.
    pub sha256: String,
    /// Its size in bytes (the one figure the interface states).
    pub bytes: u64,
}

/// How a program's download is unpacked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unpack {
    /// The file is the program, made executable.
    File,
    /// A `.tar.gz`, unpacked by the system's `tar`.
    Tar,
}

/// One platform's download of a program.
#[derive(Clone, Debug, PartialEq)]
pub struct PlatformPin {
    /// The platform (`darwin-arm64`, as Node names `process.platform` and
    /// `process.arch`).
    pub platform: &'static str,
    /// Its download.
    pub download: Download,
    /// The program's path in its folder.
    pub bin: &'static str,
}

/// A program pinned to a version and, per platform, to its download.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Its name, which names its folder.
    pub name: &'static str,
    /// What the interface calls it.
    pub title: &'static str,
    /// Its version.
    pub version: &'static str,
    /// How it is unpacked.
    pub unpack: Unpack,
    /// Its downloads.
    pub platforms: Vec<PlatformPin>,
}

/// This machine's platform as Node names it (`darwin-arm64`, `linux-x64`,
/// `win32-x64`): the pins' keys.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    format!("{os}-{arch}")
}

const CODEX: &str = "https://github.com/openai/codex/releases/download/rust-v0.177.4";
const CLAUDE_CODE: &str = "https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/claude-code-releases/2.1.346";

fn pin(
    platform: &'static str,
    url: String,
    sha256: &str,
    bytes: u64,
    bin: &'static str,
) -> PlatformPin {
    PlatformPin {
        platform,
        download: Download {
            url,
            sha256: sha256.into(),
            bytes,
        },
        bin,
    }
}

/// The provider CLIs' pins, as `server/tools.js` pins them (held by a test
/// against Node's `PINS`).
pub fn programs() -> Vec<Program> {
    vec![
        Program {
            name: "claude",
            title: "Claude Code 2.1.346",
            version: "2.1.346",
            unpack: Unpack::File,
            platforms: vec![
                pin(
                    "darwin-arm64",
                    format!("{CLAUDE_CODE}/darwin-arm64/claude"),
                    "65f4f3b6c732e4207d2aec33a56242f7d56174de531c76ac7ac5af402dc62136",
                    319535184,
                    "claude",
                ),
                pin(
                    "darwin-x64",
                    format!("{CLAUDE_CODE}/darwin-x64/claude"),
                    "f82a20200d901a49b42fcfba618eabcce33c6f51858f96220ab3c6634bc63fba",
                    298533872,
                    "claude",
                ),
                pin(
                    "linux-arm64",
                    format!("{CLAUDE_CODE}/linux-arm64/claude"),
                    "da5e5a2b886c5d1322ceaeb7f187007f7fb43bed5420e570d8de7f136d2f9efb",
                    327739136,
                    "claude",
                ),
                pin(
                    "linux-x64",
                    format!("{CLAUDE_CODE}/linux-x64/claude"),
                    "b76dfbed1b73751a5485bb8d44ea15325854909ac82010a77143b6210c220d06",
                    305488744,
                    "claude",
                ),
            ],
        },
        Program {
            name: "codex",
            title: "Codex CLI 0.177.4",
            version: "0.177.4",
            unpack: Unpack::Tar,
            platforms: vec![
                pin(
                    "darwin-arm64",
                    format!("{CODEX}/codex-package-aarch64-apple-darwin.tar.gz"),
                    "3bde8796924a26ba7a424aca76c739634bad495517d605b712dbf0a1c565c32c",
                    170807262,
                    "bin/codex",
                ),
                pin(
                    "darwin-x64",
                    format!("{CODEX}/codex-package-x86_64-apple-darwin.tar.gz"),
                    "2e2ab7331ff23b58c2cb3a16d9e8b63ffdafe67f206b81b8f82702b06551f18b",
                    184641345,
                    "bin/codex",
                ),
                pin(
                    "linux-arm64",
                    format!("{CODEX}/codex-package-aarch64-unknown-linux-musl.tar.gz"),
                    "708fa553af00bb0ced3695b4d461517a27274aa95bb0d4431061e71f962c0f94",
                    193796687,
                    "bin/codex",
                ),
                pin(
                    "linux-x64",
                    format!("{CODEX}/codex-package-x86_64-unknown-linux-musl.tar.gz"),
                    "5723c51c71532ed4b14f842a1378b1662ec893164613f639aa61a6bdb13248e9",
                    191915980,
                    "bin/codex",
                ),
            ],
        },
    ]
}

/// BlueMap's version, as `server/bluemap.js` pins it (`VERSION`).
pub const BLUEMAP_VERSION: &str = "5.22";

/// BlueMap's CLI jar, as `server/bluemap.js` pins it (`JAR_URL`,
/// `JAR_SHA256`; held by a test against that file): a shared page shows
/// builds with the web app inside it (`mcbench_tools::share_viewer`).
pub fn bluemap() -> Download {
    Download {
        url: format!(
            "https://github.com/BlueMap-Minecraft/BlueMap/releases/download/v{BLUEMAP_VERSION}/bluemap-{BLUEMAP_VERSION}-cli.jar"
        ),
        sha256: "a2289d649f6a83e04cf222abcd3d4f2df4e32e61147015f921c05066f63eefb7".into(),
        bytes: 6_633_996,
    }
}

/// A download that fails on the network (no connection, a 5xx answer, a
/// body that ends early) is tried again, this many times in all,
/// [`RETRY`] apart. Any other failure, a checksum that does not match or a
/// 4xx answer, fails at once.
pub const ATTEMPTS: u32 = 3;
/// The wait between attempts.
pub const RETRY: Duration = Duration::from_secs(1);

enum Failure {
    Network(String),
    Other(String),
}

/// Downloads `url` to `target`, whose sha256 must be `sha256`, telling
/// `progress` the bytes received. The file appears whole (a rename) only
/// once its checksum matched; nothing of a failed download is kept.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    sha256: &str,
    progress: &(dyn Fn(Bytes) + Send + Sync),
) -> Result<(), String> {
    let mut attempt = 1;
    loop {
        match download_once(client, url, target, sha256, progress).await {
            Ok(()) => return Ok(()),
            Err(Failure::Other(message)) => return Err(message),
            Err(Failure::Network(message)) if attempt == ATTEMPTS => {
                return Err(format!("{message} (tried {ATTEMPTS} times)"));
            }
            Err(Failure::Network(_)) => {
                attempt += 1;
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    sha256: &str,
    progress: &(dyn Fn(Bytes) + Send + Sync),
) -> Result<(), Failure> {
    let failed = |why: String| Failure::Network(format!("The download of {url} failed: {why}"));
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| failed(cause(&e)))?;
    let status = response.status().as_u16();
    if status >= 500 {
        return Err(failed(format!("HTTP {status}")));
    }
    if !(200..300).contains(&status) {
        return Err(Failure::Other(format!(
            "The download of {url} failed (HTTP {status})"
        )));
    }
    let total = response.content_length().filter(|&n| n > 0);
    let parent = target
        .parent()
        .ok_or_else(|| Failure::Other(format!("{} has no folder", target.display())))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| Failure::Other(format!("{}: {e}", parent.display())))?;
    let temporary = PathBuf::from(format!(
        "{}.{}.download",
        target.display(),
        std::process::id()
    ));
    let written = async {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::File::create(&temporary)
            .await
            .map_err(|e| Failure::Other(format!("{}: {e}", temporary.display())))?;
        let mut hash = sha2::Sha256::new();
        let mut done = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(cause(&e)))? {
            hash.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| Failure::Other(format!("{}: {e}", temporary.display())))?;
            done += chunk.len() as u64;
            progress(Bytes { done, total });
        }
        if let Some(total) = total
            && done < total
        {
            return Err(failed(format!("it ended after {done} of {total} bytes")));
        }
        file.flush()
            .await
            .map_err(|e| Failure::Other(format!("{}: {e}", temporary.display())))?;
        Ok(hex(&hash.finalize()))
    }
    .await;
    let got = match written {
        Ok(got) => got,
        Err(e) => {
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(e);
        }
    };
    if got != sha256 {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(Failure::Other(format!(
            "{url} downloaded with sha256 {got}, but mcbench-lite expects {sha256}. It was not kept."
        )));
    }
    tokio::fs::rename(&temporary, target)
        .await
        .map_err(|e| Failure::Other(format!("{}: {e}", target.display())))
}

/// A reqwest error's deepest cause, as Node's fetch says `error.cause.message`.
pub(crate) fn cause(error: &reqwest::Error) -> String {
    let mut source: &dyn std::error::Error = error;
    while let Some(next) = source.source() {
        source = next;
    }
    source.to_string()
}

/// The folder `program` is installed in, and the path of its program there.
pub fn installed(
    program: &Program,
    dir: &Path,
    platform: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let pin = program
        .platforms
        .iter()
        .find(|p| p.platform == platform)
        .ok_or_else(|| {
            format!(
                "mcbench-lite has no pinned {} for {platform}",
                program.title
            )
        })?;
    let folder = dir.join(format!("{}-{}", program.name, program.version));
    let bin = folder.join(pin.bin);
    Ok((folder, bin))
}

/// Installs `program` for `platform` into `dir` unless it is installed, one
/// process at a time (a lock beside its folder), telling `progress` how far
/// its download is. Answers the path of its program.
pub async fn install(
    client: &reqwest::Client,
    program: &Program,
    dir: &Path,
    platform: &str,
    progress: &(dyn Fn(Bytes) + Send + Sync),
) -> Result<PathBuf, String> {
    let (folder, bin) = installed(program, dir, platform)?;
    let pin = program
        .platforms
        .iter()
        .find(|p| p.platform == platform)
        .expect("installed found it");
    if folder.is_dir() {
        return Ok(bin);
    }
    create_private(dir)?;
    let lock = PathBuf::from(format!("{}.lock", folder.display()));
    with_lock(&lock, async {
        if folder.is_dir() {
            return Ok(());
        }
        let staging = PathBuf::from(format!(
            "{}.{}.partial",
            folder.display(),
            std::process::id()
        ));
        crate::data::remove(&staging)?;
        std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        let archive = dir.join(format!(
            "{}-{}.{}.archive",
            program.name,
            program.version,
            std::process::id()
        ));
        let result = async {
            let target = if program.unpack == Unpack::File {
                staging.join(pin.bin)
            } else {
                archive.clone()
            };
            download(
                client,
                &pin.download.url,
                &target,
                &pin.download.sha256,
                progress,
            )
            .await?;
            match program.unpack {
                Unpack::File => executable(&target)?,
                Unpack::Tar => {
                    let status = tokio::process::Command::from(mcbench_spawn::command("tar"))
                        .arg("-xzf")
                        .arg(&archive)
                        .arg("-C")
                        .arg(&staging)
                        .status()
                        .await
                        .map_err(|e| format!("tar: {e}"))?;
                    if !status.success() {
                        return Err(format!("tar could not unpack {}", archive.display()));
                    }
                }
            }
            std::fs::rename(&staging, &folder).map_err(|e| format!("{}: {e}", folder.display()))
        }
        .await;
        crate::data::remove(&archive)?;
        crate::data::remove(&staging)?;
        result
    })
    .await?;
    Ok(bin)
}

/// The tools folder, private to the person's account as the data folder
/// is: the programs in it run as them, and are checked only when they are
/// downloaded.
fn create_private(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
    }
}

fn executable(file: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{}: {e}", file.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

/// Runs `work` while this process holds the file `lock`, which another
/// process waits for (every 200 ms); a lock whose holder is gone is taken
/// over (`server/pid-lock.js` withLock).
pub async fn with_lock<T>(
    lock: &Path,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    struct LockGuard<'a>(&'a Path);
    impl Drop for LockGuard<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    if let Some(parent) = lock.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = lock.with_extension(format!("lock.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&temp, std::process::id().to_string().as_bytes())
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    let linked = loop {
        match std::fs::hard_link(&temp, lock) {
            Ok(()) => break Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let holder = std::fs::read_to_string(lock).unwrap_or_default();
                if !crate::instance::alive(&holder) {
                    let _ = std::fs::remove_file(lock);
                    continue;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(e) => break Err(format!("{}: {e}", lock.display())),
        }
    };
    let _ = std::fs::remove_file(&temp);
    linked?;
    let _guard = LockGuard(lock);
    work.await
}
