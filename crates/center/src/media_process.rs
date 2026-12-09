use std::{
    fs::File,
    io::{self, Seek},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Keep complete binary outputs off the child pipes and enforce a shared operation deadline.
pub(crate) fn run(
    command: &mut Command,
    input: Option<File>,
    deadline: Instant,
    max_bytes: u64,
) -> io::Result<File> {
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let mut output = tempfile::tempfile()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::null())
        .spawn()?;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(_)) => break Err(io::Error::other("media process failed")),
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        if Instant::now() >= deadline {
            break Err(io::ErrorKind::TimedOut.into());
        }
        match output.metadata() {
            Ok(metadata) if metadata.len() > max_bytes => {
                break Err(io::ErrorKind::FileTooLarge.into());
            }
            Err(error) => break Err(error),
            _ => {}
        }
        thread::sleep(Duration::from_millis(12));
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result?;
    if output.metadata()?.len() > max_bytes {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    output.rewind()?;
    Ok(output)
}
