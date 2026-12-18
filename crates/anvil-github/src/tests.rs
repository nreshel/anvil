// Tests may unwrap: a panic is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

#[test]
fn an_address_is_read_in_any_of_its_forms() {
    let repo = |owner: &str, name: &str, branch: Option<&str>| Repo {
        owner: owner.into(),
        name: name.into(),
        branch: branch.map(str::to_string),
    };
    for (address, want) in [
        ("nreshel/anvil", repo("nreshel", "anvil", None)),
        (
            "https://github.com/nreshel/anvil",
            repo("nreshel", "anvil", None),
        ),
        (
            "https://github.com/nreshel/anvil.git",
            repo("nreshel", "anvil", None),
        ),
        ("github.com/nreshel/anvil/", repo("nreshel", "anvil", None)),
        (
            "git@github.com:nreshel/anvil.git",
            repo("nreshel", "anvil", None),
        ),
        (
            "https://github.com/a/b/tree/feature/x",
            repo("a", "b", Some("feature/x")),
        ),
        ("https://github.com/a/b/issues/4", repo("a", "b", None)),
    ] {
        assert_eq!(parse(address).unwrap(), want, "{address}");
    }
    for wrong in ["", "anvil", "https://github.com/", "a/../b", "a b/c"] {
        assert!(parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_branch_is_named_after_the_change() {
    assert_eq!(
        branch_for("Fix the README's typo!"),
        "anvil/fix-the-readme-s-typo"
    );
    assert_eq!(branch_for("  "), "anvil/changes");
}

/// A repository's files, packed as GitHub sends them.
fn packed(files: &[(&str, &str, u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, text, mode) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(*mode);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        builder
            .append_data(
                &mut header,
                format!("owner-repo-abc1234/{path}"),
                text.as_bytes(),
            )
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[test]
fn the_files_come_without_githubs_folder_and_never_land_outside() {
    let into = tempfile::tempdir().unwrap();
    let files = unpack(
        &packed(&[
            ("README.md", "hi\n", 0o644),
            ("src/run.sh", "echo\n", 0o755),
        ]),
        into.path(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(into.path().join("README.md")).unwrap(),
        "hi\n"
    );
    assert!(into.path().join("src/run.sh").exists());
    assert_eq!(files.len(), 2);
    #[cfg(unix)]
    assert_eq!(files["src/run.sh"].mode, "100755");

    // A path that climbs out is refused. The tar crate won't write one, so
    // it's put into the header by hand.
    let mut header = tar::Header::new_gnu();
    let name = b"owner-repo-abc1234/../../evil";
    header.as_old_mut().name[..name.len()].copy_from_slice(name);
    header.set_size(1);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    builder.append(&header, &b"x"[..]).unwrap();
    let evil = builder.into_inner().unwrap().finish().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let into = elsewhere.path().join("a").join("b");
    std::fs::create_dir_all(&into).unwrap();
    assert!(unpack(&evil, &into).is_err());
    assert!(!elsewhere.path().join("evil").exists());
}

/// GitHub's API, as far as Anvil uses it: answers by method and path, and
/// keeps what it was sent.
#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<(String, String, Value)>>,
}

impl Fake {
    fn answer(&self, method: &str, path: &str, body: &Value) -> (u16, Vec<u8>) {
        self.asked
            .lock()
            .unwrap()
            .push((method.to_string(), path.to_string(), body.clone()));
        let json = |value: Value| (200, value.to_string().into_bytes());
        match (method, path) {
            ("GET", "/repos/owner/repo") => json(json!({"default_branch": "main"})),
            ("GET", "/repos/owner/repo/commits/main") => {
                json(json!({"sha": "c1", "commit": {"tree": {"sha": "t1"}}}))
            }
            ("GET", "/repos/owner/repo/tarball/c1") => (
                200,
                packed(&[("README.md", "hi\n", 0o644), ("old.txt", "old\n", 0o644)]),
            ),
            ("POST", "/repos/owner/repo/git/blobs") => json(json!({"sha": "b1"})),
            ("POST", "/repos/owner/repo/git/trees") => json(json!({"sha": "t2"})),
            ("POST", "/repos/owner/repo/git/commits") => json(json!({"sha": "c2"})),
            ("POST", "/repos/owner/repo/git/refs") => json(json!({"ref": "x"})),
            ("PATCH", "/repos/owner/repo/git/refs/heads/anvil/readme") => json(json!({"ref": "x"})),
            ("POST", "/repos/owner/repo/pulls") => {
                json(json!({"html_url": "https://github.com/owner/repo/pull/7"}))
            }
            _ => (404, br#"{"message": "Not Found"}"#.to_vec()),
        }
    }
}

/// Serves `fake` on a port of this machine; gives back its address.
async fn serve(fake: Arc<Fake>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let fake = Arc::clone(&fake);
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut buffer = [0u8; 65536];
                // Head, then as much body as it says.
                let (head, body) = loop {
                    let n = stream.read(&mut buffer).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..n]);
                    if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&read[..end]).to_string();
                        let length = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while read.len() < end + 4 + length {
                            let n = stream.read(&mut buffer).await.unwrap();
                            read.extend_from_slice(&buffer[..n]);
                        }
                        break (head, read[end + 4..end + 4 + length].to_vec());
                    }
                };
                let mut words = head.lines().next().unwrap_or_default().split(' ');
                let (method, path) = (
                    words.next().unwrap_or_default(),
                    words.next().unwrap_or_default(),
                );
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (status, answer) = fake.answer(method, path, &body);
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    answer.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&answer).await.unwrap();
            });
        }
    });
    address
}

#[tokio::test]
async fn a_repository_comes_in_and_its_changes_go_back_as_a_pull_request() {
    let fake = Arc::new(Fake::default());
    let api = serve(Arc::clone(&fake)).await;
    let github = GitHub::at(&api, Some("token".into())).unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("repo");

    let record = github
        .open("https://github.com/owner/repo", None, &folder)
        .await
        .unwrap();
    assert_eq!(
        (record.branch.as_str(), record.commit.as_str()),
        ("main", "c1")
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("README.md")).unwrap(),
        "hi\n"
    );
    assert!(changes(&folder).unwrap().is_empty());
    // Not into a folder with something in it.
    assert!(matches!(
        github.open("owner/repo", None, &folder).await,
        Err(GitHubError::NotEmpty(_))
    ));
    assert!(matches!(
        github.send(&folder, "anvil/readme", "x", "").await,
        Err(GitHubError::NothingChanged)
    ));

    // Anvil works on it.
    std::fs::write(folder.join("README.md"), "hello\n").unwrap();
    std::fs::write(folder.join("new.txt"), "new\n").unwrap();
    std::fs::remove_file(folder.join("old.txt")).unwrap();
    let kinds: Vec<(String, Kind)> = changes(&folder)
        .unwrap()
        .into_iter()
        .map(|change| (change.path, change.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("README.md".to_string(), Kind::Changed),
            ("new.txt".to_string(), Kind::Added),
            ("old.txt".to_string(), Kind::Deleted),
        ]
    );

    let sent = github
        .send(&folder, "anvil/readme", "Say hello", "From Anvil.")
        .await
        .unwrap();
    assert_eq!(sent.url, "https://github.com/owner/repo/pull/7");
    assert_eq!(sent.files, 3);
    let asked = fake.asked.lock().unwrap().clone();
    let find = |path: &str| asked.iter().find(|(_, p, _)| p == path).unwrap().2.clone();
    let tree = find("/repos/owner/repo/git/trees");
    assert_eq!(tree["base_tree"], "t1");
    let deleted = tree["tree"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "old.txt")
        .unwrap();
    assert!(deleted["sha"].is_null());
    assert_eq!(find("/repos/owner/repo/git/commits")["parents"][0], "c1");
    assert_eq!(
        find("/repos/owner/repo/git/refs")["ref"],
        "refs/heads/anvil/readme"
    );
    let pull = find("/repos/owner/repo/pulls");
    assert_eq!(
        (pull["head"].as_str(), pull["base"].as_str()),
        (Some("anvil/readme"), Some("main"))
    );
    // What's there now is what GitHub has.
    assert!(changes(&folder).unwrap().is_empty());

    // More changes go to the same branch and pull request.
    std::fs::write(folder.join("README.md"), "hello again\n").unwrap();
    let again = github
        .send(&folder, "anvil/readme", "More", "")
        .await
        .unwrap();
    assert_eq!(again.url, sent.url);
    let asked = fake.asked.lock().unwrap().clone();
    let patched = asked
        .iter()
        .find(|(method, path, _)| {
            method == "PATCH" && path == "/repos/owner/repo/git/refs/heads/anvil/readme"
        })
        .unwrap();
    assert_eq!(patched.2["sha"], "c2");
    let commits: Vec<&Value> = asked
        .iter()
        .filter(|(_, path, _)| path == "/repos/owner/repo/git/commits")
        .map(|(_, _, body)| body)
        .collect();
    assert_eq!(commits[1]["parents"][0], "c2");
    assert_eq!(
        asked
            .iter()
            .filter(|(_, path, _)| path == "/repos/owner/repo/pulls")
            .count(),
        1
    );
}

#[tokio::test]
async fn githubs_refusal_is_said_plainly() {
    let api = serve(Arc::new(Fake::default())).await;
    let home = tempfile::tempdir().unwrap();
    let error = GitHub::at(&api, None)
        .unwrap()
        .open("someone/private", None, &home.path().join("p"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("private repository needs your token"),
        "{error}"
    );
    assert!(!home.path().join("p").exists());
}

/// The real GitHub: a public repository, octocat/Hello-World unless
/// ANVIL_TEST_REPO names another.
#[tokio::test]
#[ignore = "reaches github.com"]
async fn a_public_repository_comes_from_github() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("hello");
    let github = GitHub::new(None).unwrap();
    let address = std::env::var("ANVIL_TEST_REPO").unwrap_or_else(|_| "octocat/Hello-World".into());
    let record = github.open(&address, None, &folder).await.unwrap();
    assert!(
        std::fs::read_dir(&folder).unwrap().count() > 1,
        "{record:?}"
    );
    assert!(changes(&folder).unwrap().is_empty());
}
