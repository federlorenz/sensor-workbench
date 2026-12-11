//! Downloading llama.cpp's server and models, from a server on this computer
//! that answers as GitHub and Hugging Face would.
use sensor_workbench::local_models::{self, ModelState, Sources, Store};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{atomic::AtomicBool, Arc, Mutex},
};

/// Serve `files` by path, honouring byte ranges. The first request for a
/// path in `cut` gets only half its bytes, as a dropped connection would.
fn serve(
    files: impl FnOnce(&str) -> BTreeMap<String, Vec<u8>>,
    cut: Vec<String>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let files = files(&address);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let cut = Arc::new(Mutex::new(cut));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut range = None;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("range: bytes=") {
                    range = value.trim().trim_end_matches('-').parse::<usize>().ok();
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
            seen.lock().unwrap().push(format!("{path} {range:?}"));
            let mut stream = stream;
            let Some(body) = files.get(&path) else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            };
            let start = range.unwrap_or(0);
            let status = if range.is_some() {
                "206 Partial Content"
            } else {
                "200 OK"
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len() - start
            );
            let mut cut = cut.lock().unwrap();
            let end = if let Some(index) = cut.iter().position(|cut| *cut == path) {
                cut.remove(index);
                start + (body.len() - start) / 2
            } else {
                body.len()
            };
            let _ = stream.write_all(&body[start..end]);
        }
    });
    (address, requests)
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[test]
fn a_model_download_resumes_and_is_checked() -> anyhow::Result<()> {
    let model = local_models::model("qwen3.5-4b").unwrap();
    let weights: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let tree = serde_json::json!([
        {"type": "file", "path": "Qwen3.5-4B-Q4_K_M.gguf", "size": 135,
         "lfs": {"oid": sha256(&weights), "size": weights.len()}},
        {"type": "file", "path": "Qwen3.5-4B-UD-Q4_K_M.gguf", "size": 135},
        {"type": "file", "path": "mmproj-F16.gguf", "size": 10},
    ]);
    let file = format!("/{}/resolve/main/Qwen3.5-4B-Q4_K_M.gguf", model.repository);
    let files = BTreeMap::from([
        (
            format!("/api/models/{}/tree/main?recursive=true", model.repository),
            tree.to_string().into_bytes(),
        ),
        (file.clone(), weights.clone()),
    ]);
    let (address, requests) = serve(|_| files, vec![file.clone()]);
    let sources = Sources {
        github_api: address.clone(),
        hugging_face: address,
    };
    let folder = tempfile::tempdir()?;
    let store = Store::new(folder.path());
    assert_eq!(store.state(model), ModelState::Missing);
    let cancel = AtomicBool::new(false);
    let mut last = None;

    // The connection drops halfway: the part downloaded is kept.
    let error = store
        .download_model(
            model,
            &sources,
            &mut |progress| last = Some(progress),
            &cancel,
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("stopped") || format!("{error:#}").contains("ended at"),
        "{error:#}"
    );
    assert!(matches!(store.state(model), ModelState::Partial(bytes) if bytes == 1_500_000));

    // Trying again carries on from there, and the whole file is checked.
    let files = store.download_model(
        model,
        &sources,
        &mut |progress| last = Some(progress),
        &cancel,
    )?;
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(&files[0])?, weights);
    assert_eq!(
        store.state(model),
        ModelState::Ready(files.clone(), 3_000_000)
    );
    let last = last.unwrap();
    assert_eq!((last.done, last.total), (3_000_000, Some(3_000_000)));
    assert_eq!(last.stage, "Downloading Qwen3.5 4B");
    let seen = requests.lock().unwrap().clone();
    assert!(seen.contains(&format!("{file} Some(1500000)")), "{seen:?}");

    // Once downloaded, nothing more is fetched.
    let count = seen.len();
    store.download_model(model, &sources, &mut |_| {}, &cancel)?;
    assert_eq!(store.state(model), ModelState::Ready(files, 3_000_000));
    assert_eq!(requests.lock().unwrap().len(), count);
    store.remove(model)?;
    assert_eq!(store.state(model), ModelState::Missing);
    Ok(())
}

#[test]
fn a_damaged_download_is_thrown_away() -> anyhow::Result<()> {
    let model = local_models::model("gemma4-26b-a4b").unwrap();
    let tree = serde_json::json!([
        {"type": "file", "path": "gemma-Q4_K_M.gguf", "lfs": {"oid": sha256(b"right"), "size": 5}},
    ]);
    let files = BTreeMap::from([
        (
            format!("/api/models/{}/tree/main?recursive=true", model.repository),
            tree.to_string().into_bytes(),
        ),
        (
            format!("/{}/resolve/main/gemma-Q4_K_M.gguf", model.repository),
            b"wrong".to_vec(),
        ),
    ]);
    let (address, _) = serve(|_| files, Vec::new());
    let sources = Sources {
        github_api: address.clone(),
        hugging_face: address,
    };
    let folder = tempfile::tempdir()?;
    let store = Store::new(folder.path());
    let error = store
        .download_model(model, &sources, &mut |_| {}, &AtomicBool::new(false))
        .unwrap_err();
    assert!(error.to_string().contains("damaged"), "{error}");
    assert_eq!(store.state(model), ModelState::Missing);
    Ok(())
}

#[test]
fn llama_cpp_is_installed_from_its_latest_build() -> anyhow::Result<()> {
    // An archive as llama.cpp packs it, with the server in a folder.
    let mut archive = Vec::new();
    {
        let encoder = flate2::write::GzEncoder::new(&mut archive, flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        let name = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        for (path, body) in [
            (format!("llama-b9000/{name}"), b"#!/bin/sh\n".to_vec()),
            ("llama-b9000/libllama.so".to_owned(), b"lib".to_vec()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, path, &body[..])?;
        }
        tar.into_inner()?.finish()?;
    }
    // A zip for Windows, with the same contents.
    let mut zipped = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut zipped);
        zip.start_file("llama-server.exe", zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"MZ")?;
        zip.finish()?;
    }
    let (address, _) = serve(
        |address| {
            let mut files = BTreeMap::new();
            let mut assets = Vec::new();
            for (suffix, body) in [
                ("ubuntu-x64.tar.gz", &archive),
                ("ubuntu-arm64.tar.gz", &archive),
                ("macos-arm64.tar.gz", &archive),
                ("macos-x64.tar.gz", &archive),
                ("win-cpu-x64.zip", zipped.get_ref()),
                ("win-cpu-arm64.zip", zipped.get_ref()),
            ] {
                let name = format!("llama-b9000-bin-{suffix}");
                files.insert(format!("/download/{name}"), body.clone());
                assets.push(serde_json::json!({
                    "name": name,
                    "size": body.len(),
                    "browser_download_url": format!("{address}/download/{name}"),
                }));
            }
            // Newest first, as GitHub lists them: a numbered version
            // without servers, then the build with them.
            files.insert(
                "/repos/ggml-org/llama.cpp/releases?per_page=30".to_owned(),
                serde_json::json!([
                    {"tag_name": "v1.1.1", "assets": []},
                    {"tag_name": "b9000", "assets": assets},
                ])
                .to_string()
                .into_bytes(),
            );
            files
        },
        Vec::new(),
    );
    let sources = Sources {
        github_api: address.clone(),
        hugging_face: address,
    };
    let folder = tempfile::tempdir()?;
    let store = Store::new(folder.path());
    assert!(store.runtime().is_none());
    let mut stages = Vec::new();
    let server = store.install_runtime(
        &sources,
        &mut |progress| stages.push(progress.stage),
        &AtomicBool::new(false),
    )?;
    assert!(server.is_file());
    assert!(server.ends_with(if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }));
    let (installed, release) = store.runtime().unwrap();
    assert_eq!((installed, release.as_str()), (server.clone(), "b9000"));
    assert!(stages
        .iter()
        .any(|stage| stage == "Downloading llama.cpp b9000"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(server.metadata()?.permissions().mode() & 0o111, 0o111);
    }
    // Installed once; asking again uses it.
    assert_eq!(
        store.install_runtime(&sources, &mut |_| {}, &AtomicBool::new(false))?,
        server
    );
    Ok(())
}

/// A stand-in for llama.cpp's server: a Python script that answers
/// /health with 503 twice, as while loading, then 200.
#[cfg(unix)]
#[test]
fn the_server_starts_with_the_model_and_stops() -> anyhow::Result<()> {
    use sensor_workbench::assistant::connection::Connection;
    use std::os::unix::fs::PermissionsExt;
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        return Ok(());
    }
    let folder = tempfile::tempdir()?;
    let store = Store::new(folder.path());
    let model = local_models::model("qwen3.5-4b").unwrap();
    let runtime = folder.path().join("llama.cpp/b1");
    std::fs::create_dir_all(&runtime)?;
    let script = runtime.join("llama-server");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import http.server, sys
args = sys.argv[1:]
open(sys.argv[0] + ".args", "w").write("\n".join(args))
port = int(args[args.index("--port") + 1])
calls = {"n": 0}
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        calls["n"] += 1
        self.send_response(503 if calls["n"] <= 2 else 200)
        self.end_headers()
    def log_message(self, *a): pass
print("loading model", flush=True)
http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#,
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    std::fs::write(
        folder.path().join("llama.cpp/current.txt"),
        "b1\nb1/llama-server\n",
    )?;
    let models = folder.path().join("models").join(model.id);
    std::fs::create_dir_all(&models)?;
    std::fs::write(models.join("q.gguf"), b"GGUF")?;
    std::fs::write(models.join("files.txt"), "q.gguf\n")?;

    let mut server = local_models::Server::start(&store, model, &AtomicBool::new(false))?;
    assert!(server.is_running());
    let arguments = std::fs::read_to_string(script.with_extension("args"))?;
    assert!(arguments.starts_with(&format!(
        "-m\n{}\n-c\n32768\n-np\n1",
        models.join("q.gguf").display()
    )));
    assert!(arguments.contains("enable_thinking"));
    let connection = server.connection(&Connection {
        model: "something else".into(),
        corrections: 3,
        ..Connection::default()
    });
    assert_eq!(
        connection.url,
        format!("http://127.0.0.1:{}/v1", server.port)
    );
    assert_eq!(
        (connection.model.as_str(), connection.corrections),
        ("qwen3.5-4b", 3)
    );
    assert!(server.log_tail().contains("loading model"));
    server.stop();
    assert!(!server.is_running());
    Ok(())
}
