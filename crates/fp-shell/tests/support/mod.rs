use std::process::{ExitStatus, Output};

fn excerpt(bytes: &[u8]) -> String {
    const LIMIT: usize = 16 * 1024;
    if bytes.len() <= LIMIT {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    format!(
        "{}\n[{} bytes omitted]\n{}",
        String::from_utf8_lossy(&bytes[..LIMIT / 2]),
        bytes.len() - LIMIT,
        String::from_utf8_lossy(&bytes[bytes.len() - LIMIT / 2..])
    )
}

pub fn diagnostic(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "child status: {status:?} ({status})\nstdout:\n{}\nstderr:\n{}",
        excerpt(stdout),
        excerpt(stderr)
    )
}

pub fn output_diagnostic(output: &Output) -> String {
    diagnostic(output.status, &output.stdout, &output.stderr)
}
