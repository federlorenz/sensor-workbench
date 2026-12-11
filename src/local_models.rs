//! Language models run on this computer for the Assistant: a few suggested
//! models, downloaded from Hugging Face, and llama.cpp's server, downloaded
//! from its GitHub releases, which the app starts and stops itself.
//!
//! Everything is kept in one folder: the server in `llama.cpp/`, each
//! model in `models/ID/`. Downloads resume where they stopped, and model
//! files are checked against the SHA-256 Hugging Face gives for them.
use crate::assistant::connection::{Connection, Provider};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// A model the app offers to download and run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalModel {
    /// A short name, used for its folder and on the command line.
    pub id: &'static str,
    pub name: &'static str,
    /// What it is good for, in a line.
    pub about: &'static str,
    /// The Hugging Face repository of its GGUF files.
    pub repository: &'static str,
    /// The quantisations to take, in order of preference, as the files are
    /// named: `NAME-Q4_K_M.gguf`, `NAME-UD-Q4_K_M.gguf`. Repositories differ
    /// in which they publish: Unsloth's larger ones have only their own
    /// dynamic (UD) quantisations.
    pub quantisations: &'static [&'static str],
    /// About how much it downloads, and how much memory it needs, in GB.
    pub size_gb: f64,
    /// More arguments for llama.cpp's server, such as to turn thinking off.
    pub arguments: &'static [&'static str],
}

/// About 4.5 bits a weight: the usual balance of size and quality.
const FOUR_BIT: &[&str] = &["Q4_K_M", "UD-Q4_K_M", "UD-Q4_K_XL"];

/// Turns off Qwen's thinking, which on a CPU adds minutes to each reply.
const QWEN_NO_THINKING: &[&str] = &["--chat-template-kwargs", r#"{"enable_thinking":false}"#];

/// The suggested models, smallest first.
pub const MODELS: [LocalModel; 3] = [
    LocalModel {
        id: "qwen3.5-4b",
        name: "Qwen3.5 4B",
        about: "Small and quick: a first try, and the small model to compare with.",
        repository: "unsloth/Qwen3.5-4B-GGUF",
        quantisations: FOUR_BIT,
        size_gb: 2.7,
        arguments: QWEN_NO_THINKING,
    },
    LocalModel {
        id: "gemma4-26b-a4b",
        name: "Gemma 4 26B-A4B",
        about: "Mixture of experts using about 4B parameters per word: \
                fast on a CPU. Needs about 18 GB of memory.",
        repository: "unsloth/gemma-4-26B-A4B-it-GGUF",
        quantisations: FOUR_BIT,
        size_gb: 16.9,
        arguments: &[],
    },
    LocalModel {
        id: "qwen3.6-35b-a3b",
        name: "Qwen3.6 35B-A3B",
        about: "Mixture of experts using about 3B parameters per word: the \
                strongest of the three. Needs about 23 GB of memory.",
        repository: "unsloth/Qwen3.6-35B-A3B-GGUF",
        quantisations: FOUR_BIT,
        size_gb: 22.1,
        arguments: QWEN_NO_THINKING,
    },
];

pub fn model(id: &str) -> Option<&'static LocalModel> {
    MODELS.iter().find(|model| model.id == id)
}

/// The context the server is started with: room for the prompt, about
/// 15,000 tokens, its corrections and the replies.
pub const CONTEXT: u32 = 32_768;

/// Where downloads come from: the real sites, or a test's server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    /// GitHub's API, without a trailing slash.
    pub github_api: String,
    /// Hugging Face, without a trailing slash.
    pub hugging_face: String,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            github_api: "https://api.github.com".into(),
            hugging_face: "https://huggingface.co".into(),
        }
    }
}

/// How far a download has come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// What is being done, such as "Downloading Qwen3.5 4B".
    pub stage: String,
    pub done: u64,
    pub total: Option<u64>,
}

/// The folder the models and the server are kept in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    pub folder: PathBuf,
}

/// Whether a model is downloaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelState {
    Missing,
    /// Part downloaded: this many bytes so far.
    Partial(u64),
    /// Downloaded: its files (the first is the one to load) and their size.
    Ready(Vec<PathBuf>, u64),
}

impl Store {
    /// The app's own store, `local-models` in its data folder.
    pub fn default_store() -> Option<Self> {
        crate::data_folder().map(|folder| Self::new(folder.join("local-models")))
    }

    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    fn model_folder(&self, model: &LocalModel) -> PathBuf {
        self.folder.join("models").join(model.id)
    }

    fn runtime_folder(&self) -> PathBuf {
        self.folder.join("llama.cpp")
    }

    /// The list of a downloaded model's files, written when the download
    /// completes.
    fn manifest(&self, model: &LocalModel) -> PathBuf {
        self.model_folder(model).join("files.txt")
    }

    pub fn state(&self, model: &LocalModel) -> ModelState {
        let folder = self.model_folder(model);
        if let Ok(list) = std::fs::read_to_string(self.manifest(model)) {
            let files: Vec<PathBuf> = list
                .lines()
                .filter(|line| !line.is_empty())
                .map(|name| folder.join(name))
                .collect();
            if !files.is_empty() && files.iter().all(|file| file.is_file()) {
                let size = files
                    .iter()
                    .filter_map(|file| file.metadata().ok())
                    .map(|metadata| metadata.len())
                    .sum();
                return ModelState::Ready(files, size);
            }
        }
        let partial: u64 = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .map(|metadata| metadata.len())
            .sum();
        if partial > 0 {
            ModelState::Partial(partial)
        } else {
            ModelState::Missing
        }
    }

    /// Delete a model's files.
    pub fn remove(&self, model: &LocalModel) -> Result<()> {
        let folder = self.model_folder(model);
        if folder.exists() {
            std::fs::remove_dir_all(&folder)
                .with_context(|| format!("Could not delete {}", folder.display()))?;
        }
        Ok(())
    }

    /// The installed server, and its release, if there is one.
    pub fn runtime(&self) -> Option<(PathBuf, String)> {
        let text = std::fs::read_to_string(self.runtime_folder().join("current.txt")).ok()?;
        let (release, relative) = text.trim().split_once('\n')?;
        let server = self.runtime_folder().join(relative.trim());
        server
            .is_file()
            .then(|| (server, release.trim().to_owned()))
    }

    /// Download llama.cpp's latest build for this computer, unless one is
    /// installed, and return its server.
    pub fn install_runtime(
        &self,
        sources: &Sources,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<PathBuf> {
        if let Some((server, _)) = self.runtime() {
            return Ok(server);
        }
        let suffixes = release_suffixes().context(
            "llama.cpp publishes no ready-made server for this kind of computer; install \
             it yourself and use its address instead",
        )?;
        progress(Progress {
            stage: "Finding llama.cpp's latest build".into(),
            done: 0,
            total: None,
        });
        // GitHub's "latest" release is llama.cpp's latest numbered version,
        // such as v1.1.1, which has no ready-made servers: those come with
        // its builds, such as b12977, released several times a day. So the
        // newest release that has one for this computer is taken.
        let url = format!(
            "{}/repos/ggml-org/llama.cpp/releases?per_page={RELEASES_SEARCHED}",
            sources.github_api
        );
        let releases: serde_json::Value = serde_json::from_str(&get_text(&url)?)
            .with_context(|| format!("{url} sent something other than a list of releases"))?;
        let (release, asset) = pick_release(&releases, suffixes).with_context(|| {
            format!(
                "None of llama.cpp's {RELEASES_SEARCHED} latest releases has a file ending in {}",
                suffixes.join(" or ")
            )
        })?;
        let tag = release["tag_name"]
            .as_str()
            .context("The release has no name")?
            .to_owned();
        let name = asset["name"].as_str().unwrap_or_default().to_owned();
        let download = asset["browser_download_url"]
            .as_str()
            .context("The release's file has no address")?;
        let folder = self.runtime_folder().join(&tag);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("Could not make {}", folder.display()))?;
        let archive = folder.join(&name);
        let stage = format!("Downloading llama.cpp {tag}");
        download_file(
            download,
            &archive,
            asset["size"].as_u64(),
            None,
            &stage,
            progress,
            cancel,
        )?;
        progress(Progress {
            stage: format!("Unpacking llama.cpp {tag}"),
            done: 0,
            total: None,
        });
        unpack(&archive, &folder)?;
        let _ = std::fs::remove_file(&archive);
        let server = find_file(&folder, server_name())
            .with_context(|| format!("llama.cpp's {name} has no {}", server_name()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Archives keep their modes, but a zip may not.
            let _ = std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755));
        }
        let relative = server
            .strip_prefix(self.runtime_folder())
            .unwrap_or(&server)
            .to_string_lossy()
            .replace('\\', "/");
        std::fs::write(
            self.runtime_folder().join("current.txt"),
            format!("{tag}\n{relative}\n"),
        )?;
        Ok(server)
    }

    /// Download a model's files from Hugging Face, resuming a download
    /// that stopped, and check each against its SHA-256.
    pub fn download_model(
        &self,
        model: &LocalModel,
        sources: &Sources,
        progress: &mut dyn FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Vec<PathBuf>> {
        if let ModelState::Ready(files, _) = self.state(model) {
            return Ok(files);
        }
        progress(Progress {
            stage: format!("Finding {}'s files", model.name),
            done: 0,
            total: None,
        });
        let url = format!(
            "{}/api/models/{}/tree/main?recursive=true",
            sources.hugging_face, model.repository
        );
        let tree: serde_json::Value = serde_json::from_str(&get_text(&url)?)
            .with_context(|| format!("{url} sent something other than a list of files"))?;
        let files = model
            .quantisations
            .iter()
            .find_map(|quantisation| pick_model_files(&tree, quantisation))
            .with_context(|| {
                format!(
                    "{} has no {} GGUF file",
                    model.repository,
                    model.quantisations.join(", ")
                )
            })?;
        let folder = self.model_folder(model);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("Could not make {}", folder.display()))?;
        let total: u64 = files.iter().map(|file| file.size).sum();
        let mut before = 0;
        let mut paths = Vec::new();
        for file in &files {
            let name = file.path.rsplit('/').next().unwrap_or(&file.path);
            let path = folder.join(name);
            let stage = format!("Downloading {}", model.name);
            download_file(
                &format!(
                    "{}/{}/resolve/main/{}",
                    sources.hugging_face, model.repository, file.path
                ),
                &path,
                Some(file.size),
                file.sha256.as_deref(),
                &stage,
                &mut |step| {
                    progress(Progress {
                        stage: step.stage,
                        done: before + step.done,
                        total: Some(total),
                    })
                },
                cancel,
            )?;
            before += file.size;
            paths.push(path);
        }
        let names: Vec<String> = paths
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        std::fs::write(self.manifest(model), names.join("\n") + "\n")?;
        Ok(paths)
    }
}

/// The endings of llama.cpp's release files for this computer, newest
/// packaging first.
fn release_suffixes() -> Option<&'static [&'static str]> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => &["-bin-ubuntu-x64.tar.gz", "-bin-ubuntu-x64.zip"],
        ("linux", "aarch64") => &["-bin-ubuntu-arm64.tar.gz", "-bin-ubuntu-arm64.zip"],
        ("macos", "aarch64") => &["-bin-macos-arm64.tar.gz", "-bin-macos-arm64.zip"],
        ("macos", "x86_64") => &["-bin-macos-x64.tar.gz", "-bin-macos-x64.zip"],
        ("windows", "x86_64") => &["-bin-win-cpu-x64.zip"],
        ("windows", "aarch64") => &["-bin-win-cpu-arm64.zip"],
        _ => return None,
    })
}

/// How many of llama.cpp's latest releases are searched for a server.
const RELEASES_SEARCHED: usize = 30;

/// The newest release, of those listed newest first, with a server for
/// this computer, and that file. Drafts are passed over.
fn pick_release<'a>(
    releases: &'a serde_json::Value,
    suffixes: &[&str],
) -> Option<(&'a serde_json::Value, &'a serde_json::Value)> {
    releases
        .as_array()?
        .iter()
        .filter(|release| release["draft"] != true)
        .find_map(|release| Some((release, pick_asset(release, suffixes)?)))
}

fn pick_asset<'a>(
    release: &'a serde_json::Value,
    suffixes: &[&str],
) -> Option<&'a serde_json::Value> {
    let assets = release["assets"].as_array()?;
    suffixes.iter().find_map(|suffix| {
        assets.iter().find(|asset| {
            asset["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("llama-") && name.ends_with(suffix))
        })
    })
}

fn server_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// A file of a model on Hugging Face.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteFile {
    path: String,
    size: u64,
    sha256: Option<String>,
}

/// The GGUF files of one quantisation, in order: one file, or the parts of
/// a split one (`-00001-of-00002.gguf`). Vision projectors are left out.
fn pick_model_files(tree: &serde_json::Value, quantisation: &str) -> Option<Vec<RemoteFile>> {
    let mut files: Vec<RemoteFile> = tree
        .as_array()?
        .iter()
        .filter(|entry| entry["type"] == "file")
        .filter_map(|entry| {
            let path = entry["path"].as_str()?;
            let name = path.rsplit('/').next()?;
            let stem = name.strip_suffix(".gguf")?;
            if name.to_ascii_lowercase().contains("mmproj") {
                return None;
            }
            // Split files end in -00001-of-00002.
            let stem = match stem.rsplit_once("-of-") {
                Some((front, count)) if count.chars().all(|c| c.is_ascii_digit()) => front
                    .rsplit_once('-')
                    .filter(|(_, part)| part.chars().all(|c| c.is_ascii_digit()))
                    .map_or(stem, |(front, _)| front),
                _ => stem,
            };
            let named = stem.ends_with(&format!("-{quantisation}"))
                && (quantisation.starts_with("UD-")
                    || !stem.ends_with(&format!("-UD-{quantisation}")));
            named.then(|| RemoteFile {
                path: path.to_owned(),
                size: entry["lfs"]["size"]
                    .as_u64()
                    .or_else(|| entry["size"].as_u64())
                    .unwrap_or(0),
                sha256: entry["lfs"]["oid"].as_str().map(str::to_owned),
            })
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    (!files.is_empty()).then_some(files)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .user_agent(concat!(
            "sensor-workbench/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/federlorenz/sensor-workbench)"
        ))
        .build()
        .new_agent()
}

fn get_text(url: &str) -> Result<String> {
    agent()
        .get(url)
        .header("accept", "application/json")
        .call()
        .with_context(|| format!("Could not reach {url}"))?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .with_context(|| format!("Could not read {url}"))
}

/// Download `url` to `path` through `path.part`, picking up where an
/// earlier download stopped. When `sha256` is given, the file must match it.
fn download_file(
    url: &str,
    path: &Path,
    size: Option<u64>,
    sha256: Option<&str>,
    stage: &str,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<()> {
    let part = path.with_extension(format!(
        "{}.part",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    let mut hasher = Sha256::new();
    let mut done = 0;
    // Hash what is already there, to carry on from it.
    if let Ok(mut file) = std::fs::File::open(&part) {
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            done += read as u64;
        }
    }
    if size.is_some_and(|size| done > size) {
        std::fs::remove_file(&part)?;
        hasher = Sha256::new();
        done = 0;
    }
    if size != Some(done) || done == 0 {
        let mut request = agent().get(url);
        if done > 0 {
            request = request.header("range", &format!("bytes={done}-"));
        }
        let response = request
            .call()
            .with_context(|| format!("Could not download {url}"))?;
        let resumed = response.status().as_u16() == 206;
        if done > 0 && !resumed {
            // The server sends the whole file: start again.
            hasher = Sha256::new();
            done = 0;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .with_context(|| format!("Could not write {}", part.display()))?;
        let mut reader = response.into_body().into_reader();
        let mut buffer = vec![0; 1 << 20];
        let mut last = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("The download was cancelled; it carries on from here next time");
            }
            let read = reader
                .read(&mut buffer)
                .with_context(|| format!("The download of {url} stopped"))?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])
                .with_context(|| format!("Could not write {}", part.display()))?;
            hasher.update(&buffer[..read]);
            done += read as u64;
            if last.elapsed() > Duration::from_millis(200) {
                last = Instant::now();
                progress(Progress {
                    stage: stage.to_owned(),
                    done,
                    total: size,
                });
            }
        }
        file.flush()?;
    }
    progress(Progress {
        stage: stage.to_owned(),
        done,
        total: size,
    });
    if let Some(size) = size {
        ensure!(
            done == size,
            "The download of {url} ended at {done} of {size} bytes; try again to carry on"
        );
    }
    if let Some(expected) = sha256 {
        let actual = format!("{:x}", hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = std::fs::remove_file(&part);
            bail!("The download of {url} is damaged (its SHA-256 does not match); try again");
        }
    }
    std::fs::rename(&part, path)
        .with_context(|| format!("Could not move the download to {}", path.display()))?;
    Ok(())
}

/// Unpack a .zip or .tar.gz archive into `folder`.
fn unpack(archive: &Path, folder: &Path) -> Result<()> {
    let name = archive.to_string_lossy().to_ascii_lowercase();
    let file = std::fs::File::open(archive)
        .with_context(|| format!("Could not open {}", archive.display()))?;
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file)
            .with_context(|| format!("{} is not a zip archive", archive.display()))?;
        zip.extract(folder)
            .with_context(|| format!("Could not unpack {}", archive.display()))?;
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(folder)
            .with_context(|| format!("Could not unpack {}", archive.display()))?;
    } else {
        bail!(
            "{} is neither a zip nor a tar.gz archive",
            archive.display()
        );
    }
    Ok(())
}

fn find_file(folder: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|file| file == name) {
            return Some(path);
        }
    }
    None
}

/// llama.cpp's server running a model, stopped when dropped, and with the
/// app: on Linux the system stops it when the app ends, however it ends, and
/// on Windows so does the job it is put in.
pub struct Server {
    pub model: &'static LocalModel,
    pub port: u16,
    /// Where the server writes what it does.
    pub log: PathBuf,
    /// Dropping it tells the thread that keeps the server to stop it.
    stop: Option<mpsc::Sender<()>>,
    keeper: Option<std::thread::JoinHandle<()>>,
    /// How the server ended, once it has.
    ended: Arc<Mutex<Option<String>>>,
}

/// The arguments the server is started with.
pub fn server_arguments(model: &LocalModel, file: &Path, port: u16) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "-m",
        &file.to_string_lossy(),
        "-c",
        &CONTEXT.to_string(),
        // One conversation at a time keeps the prompt's fixed part ready
        // from one request to the next.
        "-np",
        "1",
        "--jinja",
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
    ]
    .iter()
    .map(|argument| argument.to_string())
    .collect();
    arguments.extend(model.arguments.iter().map(|argument| argument.to_string()));
    arguments
}

impl Server {
    /// Start the server with a downloaded model, and wait until it has
    /// loaded it. `cancel` stops the wait, and the server.
    pub fn start(store: &Store, model: &'static LocalModel, cancel: &AtomicBool) -> Result<Self> {
        let (server, _) = store
            .runtime()
            .context("Download llama.cpp's server first")?;
        let ModelState::Ready(files, _) = store.state(model) else {
            bail!("Download {} first", model.name);
        };
        // A free port, given back for the server to take.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let log = store.folder.join("server.log");
        let output = std::fs::File::create(&log)
            .with_context(|| format!("Could not write {}", log.display()))?;
        let folder = server.parent().unwrap_or(Path::new("."));
        let mut command = Command::new(&server);
        command
            .args(server_arguments(model, &files[0], port))
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            // Its libraries are beside it.
            let mut paths = std::ffi::OsString::from(folder);
            if let Some(more) = std::env::var_os("LD_LIBRARY_PATH") {
                paths.push(":");
                paths.push(more);
            }
            command.env("LD_LIBRARY_PATH", paths);
            // Stopped when the thread that started it ends, which the
            // keeper thread below does only with the app or the server.
            unsafe {
                command.pre_exec(|| {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window.
            command.creation_flags(0x0800_0000);
        }
        let (started, spawned) = mpsc::channel();
        let (stop, stopped) = mpsc::channel::<()>();
        let ended = Arc::new(Mutex::new(None));
        let ending = Arc::clone(&ended);
        let path = server.clone();
        // The thread that keeps the server, until told to stop it or until
        // the server ends.
        let keeper = std::thread::spawn(move || {
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    let _ = started.send(Err(error));
                    return;
                }
            };
            #[cfg(windows)]
            let _job = windows_job::stopped_with_app(&child);
            let _ = started.send(Ok(()));
            let status = loop {
                match stopped.recv_timeout(Duration::from_millis(250)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        let _ = child.kill();
                        break child.wait().map(|status| status.to_string());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => match child.try_wait() {
                        Ok(Some(status)) => break Ok(status.to_string()),
                        Ok(None) => {}
                        Err(error) => break Err(error),
                    },
                }
            };
            *ending.lock().unwrap() = Some(status.unwrap_or_else(|error| error.to_string()));
        });
        spawned
            .recv()
            .context("llama.cpp's server could not be started")?
            .with_context(|| format!("Could not start {}", path.display()))?;
        let mut server = Self {
            model,
            port,
            log,
            stop: Some(stop),
            keeper: Some(keeper),
            ended,
        };
        server.wait_until_ready(cancel)?;
        Ok(server)
    }

    fn wait_until_ready(&mut self, cancel: &AtomicBool) -> Result<()> {
        let health = format!("http://127.0.0.1:{}/health", self.port);
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        // Loading tens of gigabytes from a slow disk takes minutes.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30 * 60) {
            if cancel.load(Ordering::Relaxed) {
                bail!("Starting {} was cancelled", self.model.name);
            }
            if let Some(status) = self.ended.lock().unwrap().clone() {
                bail!(
                    "llama.cpp's server stopped ({status}) while loading {}:\n{}",
                    self.model.name,
                    self.log_tail()
                );
            }
            if let Ok(response) = agent.get(&health).call() {
                if response.status().is_success() {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        bail!("{} took more than 30 minutes to load", self.model.name)
    }

    /// The end of the server's log, for errors.
    pub fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(12)..].join("\n")
    }

    /// Whether the server is still running.
    pub fn is_running(&mut self) -> bool {
        self.ended.lock().unwrap().is_none()
    }

    /// The connection that asks this server.
    pub fn connection(&self, settings: &Connection) -> Connection {
        Connection {
            provider: Provider::OpenAiCompatible,
            url: format!("http://127.0.0.1:{}/v1", self.port),
            model: self.model.id.to_owned(),
            key_variable: String::new(),
            ..settings.clone()
        }
    }

    /// Stop the server, and wait until it has.
    pub fn stop(&mut self) {
        self.stop.take();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod windows_job {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
    };

    /// A job that ends its processes when its last handle closes, which
    /// Windows does when the app ends, however it ends.
    pub struct Job(HANDLE);

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub fn stopped_with_app(child: &std::process::Child) -> Option<Job> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = Job(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set == 0 || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0 {
                return None;
            }
            Some(job)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_quantisation_a_repository_has_is_taken() {
        // As in Unsloth's Qwen3.6 35B-A3B repository: no plain Q4_K_M.
        let unsloth = serde_json::json!([
            {"type": "file", "path": "Qwen3.6-35B-A3B-Q8_0.gguf", "size": 1},
            {"type": "file", "path": "Qwen3.6-35B-A3B-UD-Q4_K_M.gguf", "size": 2},
            {"type": "file", "path": "Qwen3.6-35B-A3B-UD-Q4_K_XL.gguf", "size": 3},
            {"type": "file", "path": "mmproj-BF16.gguf", "size": 4},
        ]);
        let plain = serde_json::json!([
            {"type": "file", "path": "M-Q4_K_M.gguf", "size": 1},
            {"type": "file", "path": "M-UD-Q4_K_M.gguf", "size": 2},
        ]);
        let first = |tree: &serde_json::Value| {
            FOUR_BIT
                .iter()
                .find_map(|quantisation| pick_model_files(tree, quantisation))
                .map(|files| files[0].path.clone())
        };
        assert_eq!(first(&unsloth).unwrap(), "Qwen3.6-35B-A3B-UD-Q4_K_M.gguf");
        assert_eq!(first(&plain).unwrap(), "M-Q4_K_M.gguf");
        assert!(MODELS.iter().all(|model| model.quantisations == FOUR_BIT));
    }

    #[test]
    fn model_files_are_picked_by_their_quantisation() {
        let tree = serde_json::json!([
            {"type": "file", "path": "README.md", "size": 10},
            {"type": "file", "path": "Model-Q4_K_M.gguf", "size": 4, "lfs": {"oid": "aa", "size": 400}},
            {"type": "file", "path": "Model-UD-Q4_K_M.gguf", "size": 4, "lfs": {"oid": "bb", "size": 500}},
            {"type": "file", "path": "Model-Q4_K_S.gguf", "size": 4},
            {"type": "file", "path": "mmproj-F16.gguf", "size": 4},
            {"type": "directory", "path": "Q8_0"},
            {"type": "file", "path": "Q8_0/Model-Q8_0-00002-of-00002.gguf", "size": 7},
            {"type": "file", "path": "Q8_0/Model-Q8_0-00001-of-00002.gguf", "size": 9},
        ]);
        let pick = |quantisation| pick_model_files(&tree, quantisation);
        let plain = pick("Q4_K_M").unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].path, "Model-Q4_K_M.gguf");
        assert_eq!(
            (plain[0].size, plain[0].sha256.as_deref()),
            (400, Some("aa"))
        );
        assert_eq!(pick("UD-Q4_K_M").unwrap()[0].path, "Model-UD-Q4_K_M.gguf");
        let split: Vec<_> = pick("Q8_0")
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .collect();
        assert_eq!(
            split,
            [
                "Q8_0/Model-Q8_0-00001-of-00002.gguf",
                "Q8_0/Model-Q8_0-00002-of-00002.gguf"
            ]
        );
        assert!(pick("Q2_K").is_none());
    }

    #[test]
    fn the_release_file_for_this_computer_is_picked() {
        let release = serde_json::json!({"tag_name": "b9000", "assets": [
            {"name": "llama-b9000-bin-ubuntu-vulkan-x64.tar.gz"},
            {"name": "llama-b9000-bin-ubuntu-x64.tar.gz"},
            {"name": "llama-b9000-bin-ubuntu-arm64.tar.gz"},
            {"name": "llama-b9000-bin-macos-arm64.tar.gz"},
            {"name": "llama-b9000-bin-macos-x64.tar.gz"},
            {"name": "cudart-llama-bin-win-cuda-12.4-x64.zip"},
            {"name": "llama-b9000-bin-win-cuda-12.4-x64.zip"},
            {"name": "llama-b9000-bin-win-cpu-x64.zip"},
            {"name": "llama-b9000-bin-win-cpu-arm64.zip"},
        ]});
        let pick = |suffixes: &[&str]| {
            pick_asset(&release, suffixes).map(|asset| asset["name"].as_str().unwrap().to_owned())
        };
        assert_eq!(
            pick(&["-bin-ubuntu-x64.tar.gz", "-bin-ubuntu-x64.zip"]).unwrap(),
            "llama-b9000-bin-ubuntu-x64.tar.gz"
        );
        assert_eq!(
            pick(&["-bin-win-cpu-x64.zip"]).unwrap(),
            "llama-b9000-bin-win-cpu-x64.zip"
        );
        if let Some(suffixes) = release_suffixes() {
            assert!(pick(suffixes).is_some());
        }
    }

    #[test]
    fn the_newest_build_with_a_server_is_chosen_over_a_numbered_version() {
        // llama.cpp's numbered versions come without servers; its builds,
        // listed among them, have them.
        let releases = serde_json::json!([
            {"tag_name": "b12990", "draft": true,
             "assets": [{"name": "llama-b12990-bin-ubuntu-x64.tar.gz"}]},
            {"tag_name": "v1.1.1", "assets": []},
            {"tag_name": "b12977", "assets": [
                {"name": "llama-b12977-bin-ubuntu-vulkan-x64.tar.gz"},
                {"name": "llama-b12977-bin-ubuntu-x64.tar.gz"},
            ]},
            {"tag_name": "b12976", "assets": [{"name": "llama-b12976-bin-ubuntu-x64.tar.gz"}]},
        ]);
        let (release, asset) = pick_release(&releases, &["-bin-ubuntu-x64.tar.gz"]).unwrap();
        assert_eq!(release["tag_name"], "b12977");
        assert_eq!(asset["name"], "llama-b12977-bin-ubuntu-x64.tar.gz");
        assert!(pick_release(&releases, &["-bin-win-cpu-x64.zip"]).is_none());
    }

    #[test]
    fn the_server_is_started_for_one_conversation_with_a_long_context() {
        let arguments = server_arguments(&MODELS[2], Path::new("/models/q.gguf"), 9000);
        let text = arguments.join(" ");
        assert!(text
            .starts_with("-m /models/q.gguf -c 32768 -np 1 --jinja --host 127.0.0.1 --port 9000"));
        assert!(text.ends_with(r#"--chat-template-kwargs {"enable_thinking":false}"#));
        assert!(server_arguments(&MODELS[1], Path::new("g.gguf"), 1)
            .iter()
            .all(|argument| argument != "--chat-template-kwargs"));
    }
}
