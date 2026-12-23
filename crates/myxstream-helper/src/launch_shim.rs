//! The user-program exec shim.
//!
//! Its inherited stdin is the write end of deckd's close-on-exec proof
//! pipe. The shim duplicates that endpoint with `CLOEXEC`, reports that it
//! was reached, then decodes the arguments and changes directory if requested.
//! It replaces itself with the requested program image with `/dev/null` as
//! stdin. A successful exec closes the proof endpoint atomically. A failed
//! step writes its tag and OS errno before exit.

use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};

use crate::cli::LaunchArgs;

const REACHED_RECORD: &[u8] = b"R\n";

pub(crate) fn run(args: LaunchArgs) -> u8 {
    match run_inner(args) {
        Ok(never) => match never {},
        Err(()) => crate::cli::EXIT_OS_ERROR,
    }
}

fn run_inner(args: LaunchArgs) -> Result<std::convert::Infallible, ()> {
    // `try_clone_to_owned` atomically creates a close-on-exec descriptor,
    // without clearing CLOEXEC in deckd's multithreaded process.
    let mut proof = File::from(io::stdin().as_fd().try_clone_to_owned().map_err(|_| ())?);
    proof
        .write_all(REACHED_RECORD)
        .and_then(|()| proof.flush())
        .map_err(|_| ())?;
    let working_directory = args
        .encoded_working_directory
        .map(decode_word)
        .transpose()
        .map_err(|()| fail(&mut proof, b'D', None))?;
    let command = args
        .encoded_command
        .into_iter()
        .map(decode_word)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|()| fail(&mut proof, b'D', None))?;
    if working_directory
        .as_ref()
        .is_some_and(|path| path.is_empty())
        || command.first().is_none_or(|program| program.is_empty())
    {
        fail(&mut proof, b'D', None);
        return Err(());
    }
    if let Some(directory) = working_directory {
        std::env::set_current_dir(directory)
            .map_err(|error| fail(&mut proof, b'C', Some(&error)))?;
    }
    let mut words = command.into_iter();
    let program = words.next().ok_or(())?;
    let error = Command::new(program)
        .args(words)
        .stdin(Stdio::null())
        .exec();
    fail(&mut proof, b'E', Some(&error));
    Err(())
}

fn decode_word(encoded: std::ffi::OsString) -> Result<std::ffi::OsString, ()> {
    let bytes = encoded.into_vec();
    let (pairs, remainder) = bytes.as_chunks::<2>();
    let mut decoded = Vec::with_capacity(bytes.len() / 2);
    for [high, low] in pairs {
        let high = hex_value(*high).ok_or(())?;
        let low = hex_value(*low).ok_or(())?;
        decoded.push(high.saturating_mul(16).saturating_add(low));
    }
    if !remainder.is_empty() {
        return Err(());
    }
    Ok(std::ffi::OsString::from_vec(decoded))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(byte.wrapping_sub(b'a').saturating_add(10)),
        _ => None,
    }
}

fn fail(proof: &mut File, step: u8, error: Option<&io::Error>) {
    let errno = error.and_then(io::Error::raw_os_error).unwrap_or(0);
    let _ignored = writeln!(proof, "{}:{errno}", char::from(step));
    let _ignored = proof.flush();
}
