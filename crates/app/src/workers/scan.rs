use super::*;

/// Serialize scans on their own thread. Keep only the reply channel and root here
/// so a slow filesystem cannot hold the shared library or other workers open.
pub(super) fn start(
    root: PathBuf,
    out: mpsc::Sender<Reply>,
    cancel: Arc<AtomicBool>,
) -> mpsc::Sender<Job> {
    let (tx, jobs) = mpsc::channel::<Job>();
    thread::spawn(move || {
        // The existing read path remains available during an upgrade or if
        // another process holds the write lock. A later scan retries preparation.
        if !cancel.load(Ordering::Relaxed)
            && let Err(error) = Library::open(&root).and_then(|db| db.prepare_search())
        {
            eprintln!("Search index preparation failed: {error:#}");
        }
        for job in jobs {
            let result = run(&root, &job.request.args, &cancel);
            if out.send(Reply::from_job(job, result)).is_err() {
                break;
            }
        }
    });
    tx
}

fn run(root: &Path, args: &Value, cancel: &AtomicBool) -> Result<Value> {
    // The UI clears cancellation before dispatch. A cancellation can arrive
    // while this job is still in either channel.
    if cancel.load(Ordering::Relaxed) {
        return Ok(json!(["扫描已取消"]));
    }
    let mut db = Library::open(root)?;
    if let Some(path) = args["path"].as_str() {
        db.add_folder(Path::new(path))?;
    }
    Ok(json!(db.scan(cancel)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const TIMEOUT: Duration = Duration::from_secs(3);

    fn workers(
        root: &Path,
        library: Arc<Mutex<Library>>,
        cancel: Arc<AtomicBool>,
    ) -> (mpsc::Sender<Job>, mpsc::Receiver<Reply>) {
        let (out, replies) = mpsc::channel();
        let (tx, jobs) = mpsc::channel();
        Workers {
            root: root.into(),
            library,
            out,
            cloud_reply: mpsc::channel().0,
            download_tx: mpsc::channel().0,
            generation: Arc::new(AtomicU64::new(1)),
        }
        .start(jobs, cancel);
        (tx, replies)
    }

    fn local(op: &str, args: Value) -> Job {
        Job {
            source: "local".into(),
            request: Request::new(op, args),
            generation: 1,
        }
    }

    fn shutdown(tx: mpsc::Sender<Job>, replies: mpsc::Receiver<Reply>) {
        drop(tx);
        assert!(matches!(
            replies.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn scan_uses_a_separate_connection_and_preserves_reply_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("music");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("track.mp3"), b"fixture")?;
        let shared = Arc::new(Mutex::new(Library::open(dir.path())?));
        let cancel = Arc::new(AtomicBool::new(false));
        let guard = shared.lock().unwrap();
        let (tx, replies) = workers(dir.path(), shared.clone(), cancel.clone());
        let args = json!({"path":folder});
        tx.send(local("scan", args.clone()))?;
        let reply = replies.recv_timeout(TIMEOUT)?;
        assert_eq!(reply.source, "local");
        assert_eq!(reply.generation, 1);
        assert_eq!(reply.op, "scan");
        assert_eq!(reply.args, args);
        assert!(reply.value.unwrap().is_array());
        assert_eq!(guard.tracks()?[0].title, "track");
        drop(guard);
        shutdown(tx, replies);
        assert!(cancel.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn browsing_does_not_wait_for_a_blocked_scan() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let shared = Arc::new(Mutex::new(Library::open(dir.path())?));
        let (tx, replies) = workers(dir.path(), shared, Arc::new(AtomicBool::new(false)));
        // Hold the write lock needed by add_folder. A WAL reader can still browse.
        let writer = Library::open(dir.path())?;
        writer.db.execute_batch("BEGIN IMMEDIATE")?;
        tx.send(local("scan", json!({"path":dir.path()})))?;
        tx.send(local("library", json!({})))?;
        let page = replies.recv_timeout(TIMEOUT)?;
        assert_eq!(page.op, "library");
        assert_eq!(page.value.unwrap()["items"], json!([]));
        writer.db.execute_batch("ROLLBACK")?;
        let scan = replies.recv_timeout(TIMEOUT)?;
        assert_eq!(scan.op, "scan");
        assert_eq!(scan.value.unwrap(), json!([]));
        shutdown(tx, replies);
        Ok(())
    }

    #[test]
    fn queued_cancellation_is_not_reset_by_the_worker() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let shared = Arc::new(Mutex::new(Library::open(dir.path())?));
        let cancel = Arc::new(AtomicBool::new(true));
        let (tx, replies) = workers(dir.path(), shared.clone(), cancel.clone());
        tx.send(local("scan", json!({"path":dir.path()})))?;
        let reply = replies.recv_timeout(TIMEOUT)?;
        assert_eq!(reply.value.unwrap(), json!(["扫描已取消"]));
        assert!(cancel.load(Ordering::Relaxed));
        assert!(shared.lock().unwrap().folders().is_empty());
        shutdown(tx, replies);
        Ok(())
    }
}
