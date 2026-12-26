use super::*;

#[derive(Default)]
pub(super) struct Scan {
    pub cancel: Arc<AtomicBool>,
    // Android copies every selection into one directory. A copy can finish mid-scan.
    pending_import: RefCell<Option<Value>>,
}

impl Scan {
    pub fn start(
        &self,
        ui: &AppWindow,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        args: Value,
    ) {
        if ui.get_scanning() {
            if args["path"].is_string() {
                self.pending_import.replace(Some(args));
            }
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        ui.set_scanning(true);
        send(jobs, generation, "local", "scan", args);
    }

    pub fn finish(
        &self,
        ui: &AppWindow,
        state: &UiState,
        jobs: &mpsc::Sender<Job>,
        generation: &AtomicU64,
        reply: Reply,
    ) {
        ui.set_scanning(false);
        match reply.value {
            Err(error) => ui.invoke_notify_row(format!("扫描失败 · {error}").into()),
            Ok(warnings) => {
                if let Some(first) = warnings[0].as_str() {
                    ui.invoke_notify_row(first.into());
                } else if reply.args["startup"] != true {
                    ui.invoke_notify_row("扫描完成".into());
                }
                if state.online.is_none()
                    && state.page_source == "local"
                    && matches!(state.last.op.as_str(), "library" | "search" | "liked")
                {
                    send(
                        jobs,
                        generation,
                        "local",
                        &state.last.op,
                        state.last.args.clone(),
                    );
                }
            }
        }
        if let Some(args) = self.pending_import.take() {
            self.start(ui, jobs, generation, args);
        }
    }
}

#[cfg(all(test, feature = "ui-smoke"))]
#[test]
fn one_scan_at_a_time_preserves_imports_and_independent_page_state() -> Result<()> {
    let _clock = test_ui::test_clock()?;
    let ui = AppWindow::new()?;
    let scan = Scan::default();
    let (jobs, rx) = mpsc::channel();
    let generation = AtomicU64::new(1);
    let mut state = UiState::new(Queue::default(), Default::default(), vec![]);
    state.page_source = "other".into();
    ui.set_busy(true);
    scan.start(&ui, &jobs, &generation, json!({}));
    assert!(ui.get_scanning());
    let first = rx.try_recv()?;
    scan.cancel.store(true, Ordering::Relaxed);
    scan.start(&ui, &jobs, &generation, json!({}));
    for _ in 0..2 {
        scan.start(&ui, &jobs, &generation, json!({"path":"music"}));
    }
    assert!(rx.try_recv().is_err());
    assert!(scan.cancel.load(Ordering::Relaxed));
    let finish = |job: Job| {
        scan.finish(
            &ui,
            &state,
            &jobs,
            &generation,
            Reply {
                source: job.source,
                generation: job.generation,
                op: job.request.op,
                args: job.request.args,
                value: Ok(json!([])),
            },
        );
    };
    finish(first);
    assert!(!scan.cancel.load(Ordering::Relaxed));
    assert!(ui.get_scanning());
    let next = rx.try_recv()?;
    assert_eq!(next.request.args["path"], "music");
    finish(next);
    assert!(rx.try_recv().is_err());
    assert!(!ui.get_scanning());
    assert!(ui.get_busy());
    Ok(())
}
