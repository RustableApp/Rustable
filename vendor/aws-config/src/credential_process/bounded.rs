/* Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
 * Rustable bounded-process adaptation. SPDX-License-Identifier: Apache-2.0
 */
//! An isolated runtime owns the process tree, bounded pipes, and final reaping.
//! Dropping the requesting future signals cancellation and joins that owner.
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use std::{
    io,
    process::{Command, ExitStatus, Stdio},
    thread::JoinHandle,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::oneshot,
};
use zeroize::Zeroizing;

pub(super) struct Captured {
    pub status: ExitStatus,
    pub stdout: Zeroizing<Vec<u8>>,
}
struct Owner {
    cancel: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn failure(kind: io::ErrorKind) -> io::Error {
    io::Error::new(kind, "AWS credential process failed")
}
pub(super) async fn output(command: Command) -> io::Result<Captured> {
    let (cancel, cancelled) = oneshot::channel();
    let (result, response) = oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("aws-credential-process".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let output = match runtime {
                Ok(runtime) => runtime.block_on(run(command, cancelled)),
                Err(_) => Err(failure(io::ErrorKind::Other)),
            };
            // Captured's zeroizing buffer is erased even if the receiver was cancelled.
            let _ = result.send(output);
        })
        .map_err(|_| failure(io::ErrorKind::Other))?;
    let _owner = Owner {
        cancel: Some(cancel),
        thread: Some(thread),
    };
    response.await.map_err(|_| failure(io::ErrorKind::Other))?
}
async fn read_bounded(
    mut pipe: impl AsyncRead + Unpin,
    limit: usize,
    retain: bool,
) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut count = 0usize;
    let mut chunk = Zeroizing::new([0u8; 4096]);
    loop {
        let read = pipe
            .read(&mut chunk[..])
            .await
            .map_err(|_| failure(io::ErrorKind::Other))?;
        if read == 0 {
            return Ok(bytes);
        }
        count += read;
        if count > limit {
            return Err(failure(io::ErrorKind::InvalidData));
        }
        if retain {
            bytes.extend_from_slice(&chunk[..read]);
        }
    }
}
async fn run(command: Command, mut cancelled: oneshot::Receiver<()>) -> io::Result<Captured> {
    let mut command = tokio::process::Command::from(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = CommandWrap::from(command);
    command.wrap(KillOnDrop);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::tokio::JobObject);
    let mut child = command.spawn().map_err(|_| failure(io::ErrorKind::Other))?;
    let stdout = child.stdout().take().expect("piped stdout");
    let stderr = child.stderr().take().expect("piped stderr");
    let outcome = {
        let collect = async {
            let (stdout, _, status) = tokio::try_join!(
                read_bounded(stdout, 128 * 1024, true),
                read_bounded(stderr, 64 * 1024, false),
                child.wait(),
            )?;
            Ok(Captured { status, stdout })
        };
        tokio::select! {
            output = collect => output,
            _ = &mut cancelled => Err(failure(io::ErrorKind::Interrupted)),
            _ = tokio::time::sleep(Duration::from_secs(20)) => Err(failure(io::ErrorKind::TimedOut)),
        }
    };
    // Also terminate any helper descendants after successful credentials output:
    // a credential subprocess is not a launcher for persistent background daemons.
    // Drop pipe futures before killing: no blocked pipe reader can outlive us.
    let _ = child.start_kill();
    let _ = child.wait().await;
    outcome
}
