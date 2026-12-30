use super::*;
use futures_util::FutureExt;
use std::sync::mpsc::TryRecvError;
use tokio::time::timeout;

#[tokio::test]
async fn readiness_survives_early_sends_and_worker_exit() {
    let (term, ui, _) = Terminal::channel(None);
    ui.emit(BackendEvent::Connected { id: "a".into() })
        .await
        .unwrap();
    ui.emit(BackendEvent::Output(vec![1])).await.unwrap();
    let mut ready = term.event_notifications();
    ready.changed().now_or_never().unwrap().unwrap();
    assert!(ready.changed().now_or_never().is_none());
    assert!(matches!(
        term.events.try_recv(),
        Ok(BackendEvent::Connected { id }) if id == "a"
    ));
    // A send during a drain must not be acknowledged by the preceding wake.
    ui.emit(BackendEvent::Output(vec![2])).await.unwrap();
    for n in [1, 2] {
        assert!(matches!(
            term.events.recv_timeout(Duration::ZERO),
            Ok(BackendEvent::Output(b)) if b == [n]
        ));
    }
    ready.changed().now_or_never().unwrap().unwrap();
    assert!(matches!(term.events.try_recv(), Err(TryRecvError::Empty)));
    let mut wait = std::pin::pin!(ready.changed());
    assert!(wait.as_mut().now_or_never().is_none());
    drop(ui); // No explicit Closed event on cancellation/panic.
    assert!(wait.now_or_never().unwrap().is_err());
    assert!(matches!(
        term.events.try_recv(),
        Err(TryRecvError::Disconnected)
    ));
}

#[tokio::test]
async fn saturated_queue_keeps_order_and_releases_a_blocked_writer_on_drop() {
    let (term, ui, _) = Terminal::channel(None);
    for n in 0..512u16 {
        ui.try_emit(BackendEvent::Output(n.to_le_bytes().to_vec()))
            .unwrap();
    }
    let mut ready = term.event_notifications();
    ready.changed().await.unwrap();
    let mut tail = std::pin::pin!(ui.emit(BackendEvent::Output(b"tail".to_vec())));
    assert!(tail.as_mut().now_or_never().is_none());
    assert!(!ready.has_changed().unwrap());
    for n in 0..512u16 {
        assert!(matches!(
            term.events.try_recv(),
            Ok(BackendEvent::Output(b)) if b == n.to_le_bytes()
        ));
    }
    timeout(Duration::from_secs(2), tail)
        .await
        .unwrap()
        .unwrap();
    assert!(ready.has_changed().unwrap());
    assert!(matches!(
        term.events.try_recv(),
        Ok(BackendEvent::Output(b)) if b == b"tail"
    ));

    for _ in 0..512 {
        ui.try_emit(BackendEvent::Output(vec![0])).unwrap();
    }
    let mut close = std::pin::pin!(ui.emit(BackendEvent::Closed));
    assert!(close.as_mut().now_or_never().is_none());
    drop(term);
    assert!(timeout(Duration::from_secs(2), close)
        .await
        .unwrap()
        .is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn closing_before_first_poll_reaps_an_already_started_pty() {
    let root = tempfile::tempdir().unwrap();
    // Exercise the same pre-registered PTY path as a coding agent, without
    // launching an installed tool or sourcing any shell startup files.
    let mut command = portable_pty::CommandBuilder::new("/bin/cat");
    command.env_clear();
    command.cwd(root.path());
    let manager = Arc::new(LocalShellManager::new());
    let pty = manager
        .create_process_session("cat".into(), "cat".into(), None, None, command, 80, 24)
        .await
        .unwrap();
    let (terminal, mut ui, closed) = Terminal::channel(None);
    let worker = terminal.source.clone();
    drop(terminal);
    let launch = Launch::LocalExisting(
        LocalHost {
            manager: manager.clone(),
            logger: None,
        },
        pty.clone(),
    );
    let result = ui.run(launch, 80, 24, &worker, closed).await;
    let orphaned = manager.get_session(&pty.id).await.is_some();
    if orphaned {
        manager.kill_session(&pty.id).await.unwrap();
    }
    result.unwrap();
    assert!(!orphaned, "closing before attach leaked the registered PTY");
    assert_eq!(pty.client_count(), 0);
    assert_eq!(pty.get_state().await, LocalShellState::Stopped);
}
